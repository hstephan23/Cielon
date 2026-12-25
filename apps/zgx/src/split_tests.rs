use std::path::{Path, PathBuf};

use zgx::{
    input::{InputEvent, Modifiers, PointerButton},
    scene::{Color, NodeKind, Rect},
};
use zgx_script::{ScriptHost, testing::TestApp};

use crate::plugins::{live, official, preview};

const W: f32 = 1400.;
const H: f32 = 860.;

fn ui() -> PathBuf {
    std::env::var_os("ZERON_ZGX_TEST_UI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui"))
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("zgx-split-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn mount_at(fixture: &Path, storage: &Path) -> TestApp {
    let (fixture, storage) = (fixture.to_path_buf(), storage.to_path_buf());
    let app = TestApp::new(move |runtime| ScriptHost::new(runtime, fixture).storage(storage));
    app.ui.scene.borrow_mut().resize(W, H);
    app.frames(30);
    app
}

fn mount(storage: &Path) -> TestApp {
    mount_at(&ui().join("shell_fixture.luau"), storage)
}

fn open(app: &mut TestApp, title: &str) {
    app.click(&format!("#shell-sidebar >> role:button \"{title}\""));
    app.frames(20);
}

fn full_tree(app: &mut TestApp) -> String {
    app.ui.prepare_frame();
    let opts = zgx_script::driver::TreeOptions { depth: None, budget: usize::MAX, all: false };
    let (lines, hidden) = zgx_script::driver::tree_lines(&app.ui, &app.handle, None, &opts);
    zgx_script::driver::tree_lines_text(&lines, hidden)
}

fn panes(app: &mut TestApp) -> usize {
    shown_panes(app).len()
}

fn pointer(app: &mut TestApp, event: InputEvent) {
    app.ui.dispatch_with_modifiers(event, Modifiers::default());
    app.frames(2);
}

fn carry(app: &mut TestApp, from: (f32, f32), to: (f32, f32), during: impl FnOnce(&mut TestApp)) {
    let ((sx, sy), (x, y)) = (from, to);
    let button = PointerButton::Primary;
    pointer(app, InputEvent::PointerMove { x: sx, y: sy });
    pointer(app, InputEvent::PointerDown { x: sx, y: sy, button });
    pointer(app, InputEvent::PointerMove { x: sx + 16., y: sy + 8. });
    for step in 1..=8 {
        let part = step as f32 / 8.;
        pointer(app, InputEvent::PointerMove { x: sx + (x - sx) * part, y: sy + (y - sy) * part });
    }
    assert!(app.ui.input.drag_state().is_some(), "a drag under way");
    app.frames(4);
    during(app);
    pointer(app, InputEvent::PointerUp { x, y, button });
    app.ui.input.forget_clicks();
    app.frames(20);
}

fn row_at(app: &mut TestApp, title: &str) -> (f32, f32) {
    let row = app.bounds(&format!("#shell-sidebar >> role:button \"{title}\""));
    (row.x + 40., row.y + row.height / 2.)
}

fn drag_row_to(app: &mut TestApp, title: &str, x: f32, y: f32) {
    let from = row_at(app, title);
    carry(app, from, (x, y), |_| {});
}

fn showing(app: &mut TestApp) -> (bool, bool) {
    (app.find("split-landing").is_some(), app.find("#chat-drop-mention").is_some())
}

fn mentioned(app: &mut TestApp, title: &str) -> bool {
    app.find(&format!("#chat-composer >> \"{title}\"")).is_some()
}

fn middle(r: Rect) -> (f32, f32) {
    (r.x + r.width / 2., r.y + r.height / 2.)
}

fn split_right(app: &mut TestApp, title: &str) {
    let page = app.bounds("shell-page");
    drag_row_to(app, title, page.x + page.width * 0.92, page.y + page.height / 2.);
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 1.
}

#[test]
fn a_chat_dragged_to_a_chat_s_edge_sits_beside_it_and_is_focused() {
    let mut app = mount(&scratch("drag"));
    open(&mut app, "Fix the build");
    let alone = app.bounds("shell-page");
    assert_eq!(panes(&mut app), 0, "a chat alone is no split");
    split_right(&mut app, "Tidy the tests");
    assert_eq!(panes(&mut app), 2, "{}", app.tree());
    let page = app.bounds("shell-page");
    let gap = 4.;
    assert!(near(page.width, (alone.width - gap) / 2.), "{page:?} in {alone:?}");
    assert!(near(page.x + page.width, alone.x + alone.width), "{page:?} in {alone:?}");
    assert!(near(page.height, alone.height));
}

#[test]
fn a_pane_just_added_only_fades_in_a_little_where_it_lands() {
    let mut app = mount(&scratch("arrive"));
    open(&mut app, "Fix the build");
    let page = app.bounds("shell-page");
    let (sx, sy) = row_at(&mut app, "Tidy the tests");
    let (x, y) = (page.x + page.width * 0.92, page.y + page.height / 2.);
    let button = PointerButton::Primary;
    pointer(&mut app, InputEvent::PointerMove { x: sx, y: sy });
    pointer(&mut app, InputEvent::PointerDown { x: sx, y: sy, button });
    for step in 1..=8 {
        let part = step as f32 / 8.;
        pointer(&mut app, InputEvent::PointerMove { x: sx + (x - sx) * part, y: sy + (y - sy) * part });
    }
    app.frames(4);
    pointer(&mut app, InputEvent::PointerUp { x, y, button });
    app.ui.input.forget_clicks();
    let off = |app: &mut TestApp| -> f32 {
        let lane = app.find("#split-lane-a3").expect("its lane");
        app.ui.prepare_frame();
        let scene = app.ui.scene.borrow();
        let pane = scene.parent(lane).expect("its pane");
        scene.transformed_bounds(lane).x - scene.transformed_bounds(pane).x
    };
    let (mut lo, mut hi) = (f32::MAX, f32::MIN);
    let seen: Vec<(f32, f32)> = (0..24)
        .map(|_| {
            app.frames(1);
            let at = off(&mut app);
            (lo, hi) = (lo.min(at), hi.max(at));
            (app.opacity("split-lane-a3"), app.opacity("split-lane-a1"))
        })
        .collect();
    assert!(hi - lo <= 0.011, "it stands where it lands: {lo} to {hi} in its pane");
    let between = seen.iter().filter(|s| s.0 > 0.02 && s.0 < 0.98).count();
    assert!(between >= 3, "fades in: {seen:?}");
    assert!(seen.iter().all(|s| s.0 >= 0.29), "a little, from the floor: {seen:?}");
    assert!(seen.windows(2).all(|w| w[1].0 >= w[0].0 - 1e-3), "only in: {seen:?}");
    assert!(seen.iter().all(|s| (s.1 - 1.).abs() < 1e-3), "the pane beside it stays: {seen:?}");
    let last = seen.last().unwrap();
    assert!((last.0 - 1.).abs() < 1e-3, "ends shown: {seen:?}");
}

#[test]
fn command_w_closes_the_right_panel_tab_before_the_focused_split_chat() {
    let mut app = mount(&scratch("close-tab-before-chat"));
    open(&mut app, "Fix the build");
    split_right(&mut app, "Tidy the tests");
    assert_eq!(panes(&mut app), 2);
    app.click("#titlebar >> role:button \"Panel\"");
    app.frames(40);
    app.click("#panel-open-files");
    app.frames(30);
    assert!(app.find("#panel-strip >> role:tab").is_some());
    app.click("#chat-composer >> role:textbox");
    app.frames(10);
    assert!(app.host.run_command("shell.close"));
    app.frames(30);
    assert!(app.find("#panel-strip >> role:tab").is_none(), "the panel tab closed");
    assert_eq!(panes(&mut app), 2, "both split chats remain open");
    assert!(app.host.run_command("shell.close"));
    app.frames(30);
    assert_eq!(panes(&mut app), 0, "one chat remains without split headers");
}

#[test]
fn a_click_focuses_a_pane_and_its_close_takes_it_out() {
    let mut app = mount(&scratch("focus"));
    open(&mut app, "Fix the build");
    let alone = app.bounds("shell-page");
    split_right(&mut app, "Tidy the tests");
    let right = app.bounds("shell-page");
    let button = PointerButton::Primary;
    let (x, y) = (alone.x + 60., alone.y + 8.);
    pointer(&mut app, InputEvent::PointerMove { x, y });
    pointer(&mut app, InputEvent::PointerDown { x, y, button });
    pointer(&mut app, InputEvent::PointerUp { x, y, button });
    app.ui.input.forget_clicks();
    app.frames(20);
    let left = app.bounds("shell-page");
    assert!(near(left.x, alone.x) && near(left.width, right.width), "{left:?}");
    assert!(app.host.run_command("shell.close"));
    app.frames(30);
    assert_eq!(panes(&mut app), 0);
    let after = app.bounds("shell-page");
    assert!(near(after.x, alone.x) && near(after.width, alone.width), "{after:?} {alone:?}");
}

#[test]
fn a_split_is_kept_across_a_reload_and_a_launch() {
    let storage = scratch("kept");
    {
        let mut app = mount(&storage);
        open(&mut app, "Fix the build");
        split_right(&mut app, "Tidy the tests");
        assert_eq!(panes(&mut app), 2);
        app.host.reload().expect("the reload failed");
        app.frames(30);
        assert_eq!(panes(&mut app), 2, "after a reload");
        app.host.save();
    }
    let mut app = mount(&storage);
    open(&mut app, "Fix the build");
    assert_eq!(panes(&mut app), 2, "opening one of its chats again brings the split back");
    open(&mut app, "Write the docs");
    assert_eq!(panes(&mut app), 0, "a chat in no split shows alone");
}

#[test]
fn resizing_split_panes_costs_each_about_what_one_chat_does() {
    let mut calls = Vec::new();
    for (n, ids) in [&["a1"][..], &["a1", "a3"], &["a1", "a3", "a2"], &["a1", "a3", "a2", "b1"]].into_iter().enumerate() {
        let wide = 40. + 630. * ids.len().max(2) as f32;
        let mut app = mount(&scratch(&format!("resize-{n}")));
        app.ui.scene.borrow_mut().resize(wide, H);
        app.frames(10);
        split_of(&mut app, ids);
        open(&mut app, "Fix the build");
        assert!(app.host.run_command("shell.toggle_sidebar"));
        app.frames(60);
        assert_eq!(panes(&mut app), if n == 0 { 0 } else { n + 1 });
        let before = app.calls();
        for w in (0..12).map(|i| wide - 20. * i as f32) {
            app.ui.scene.borrow_mut().resize(w, H);
            app.frame();
        }
        app.ui.scene.borrow_mut().resize(wide, H);
        app.frames(5);
        calls.push(app.calls() - before);
    }
    eprintln!("resize script calls, 1 to 4 chats: {calls:?}");
    let pane = calls[1] as f64 / 2.;
    for (n, c) in calls.iter().enumerate().skip(2) {
        let per = *c as f64 / (n + 1) as f64;
        assert!(per <= pane * 1.25, "{} chats cost {c} script calls in a resize ({per:.0} each), two {pane:.0} each: {calls:?}", n + 1);
    }
    let steps: Vec<i64> = calls.windows(2).skip(1).map(|w| w[1] as i64 - w[0] as i64).collect();
    assert!(steps.iter().all(|s| (*s as f64) <= pane * 1.25), "each pane more costs about one pane: {calls:?}");
}

#[test]
fn a_sidebar_row_splits_at_an_edge_and_attaches_in_the_middle_or_the_composer() {
    let mut app = mount(&scratch("row-targets"));
    open(&mut app, "Fix the build");
    let page = app.bounds("shell-page");
    let from = row_at(&mut app, "Write the docs");
    carry(&mut app, from, middle(page), |app| assert_eq!(showing(app), (false, true), "the middle shows Drop to mention"));
    assert_eq!(panes(&mut app), 0, "the middle doesn't split");
    assert!(mentioned(&mut app, "Write the docs"), "the middle attaches:\n{}", app.tree());
    let composer = middle(app.bounds("#chat-composer"));
    let from = row_at(&mut app, "Ship the release");
    carry(&mut app, from, composer, |app| assert_eq!(showing(app), (false, true), "the composer shows Drop to mention"));
    assert_eq!(panes(&mut app), 0, "the composer doesn't split");
    assert!(mentioned(&mut app, "Ship the release"), "the composer attaches");
    let from = row_at(&mut app, "Tidy the tests");
    carry(&mut app, from, (page.x + 20., page.y + page.height / 2.), |app| {
        assert_eq!(showing(app), (true, false), "the edge shows where it lands")
    });
    assert_eq!(panes(&mut app), 2, "the edge splits");
    let right = app.bounds("shell-page");
    assert!(near(right.x, page.x), "dropped at the left, it's the left one, focused: {right:?}");
    assert!(!mentioned(&mut app, "Tidy the tests"), "an edge doesn't attach");
}

fn grip_of(app: &mut TestApp, id: &str) -> (f32, f32) {
    let b = app.bounds(&format!("#split-pane-{id}"));
    pointer(app, InputEvent::PointerMove { x: b.x + b.width / 2., y: b.y + 10. });
    app.frames(4);
    middle(app.bounds(&format!("#split-pane-{id} >> .pane-grip")))
}

#[test]
fn a_pane_s_grip_moves_it_at_an_edge_and_attaches_in_the_middle_or_the_composer() {
    let mut app = mount(&scratch("grip-targets"));
    open(&mut app, "Fix the build");
    split_right(&mut app, "Tidy the tests");
    let right = app.bounds("shell-page");
    let composer = middle(app.bounds("#chat-composer"));
    let grip = grip_of(&mut app, "a1");
    carry(&mut app, grip, composer, |app| assert!(app.find("#split-drop-mention-a3").is_some(), "its composer shows Drop to mention"));
    assert_eq!(panes(&mut app), 2, "still the two");
    assert!(mentioned(&mut app, "Fix the build"), "its composer attaches:\n{}", app.tree());
    let grip = grip_of(&mut app, "a1");
    carry(&mut app, grip, middle(right), |app| assert!(app.find("#split-drop-mention-a3").is_some(), "its middle shows Drop to mention"));
    assert_eq!(panes(&mut app), 2, "still the two");
    assert!(mentioned(&mut app, "Fix the build"), "its middle attaches");
    let composer = app.bounds("#chat-composer");
    let low = (right.x + right.width / 2., composer.y - 20.);
    let grip = grip_of(&mut app, "a1");
    carry(&mut app, grip, low, |app| assert_eq!(showing(app), (true, false), "the bottom band shows where it lands"));
    assert_eq!(panes(&mut app), 2);
    let now = app.bounds("shell-page");
    assert!(now.width > right.width * 1.5 && now.height < right.height * 0.6, "stacked: {now:?} from {right:?}");
}

#[test]
fn a_pane_s_grown_composer_takes_a_drop_as_a_mention() {
    let mut app = mount(&scratch("grown-composer"));
    open(&mut app, "Fix the build");
    split_right(&mut app, "Tidy the tests");
    let right = app.bounds("shell-page");
    let grip = grip_of(&mut app, "a1");
    carry(&mut app, grip, middle(right), |_| {});
    assert!(mentioned(&mut app, "Fix the build"));
    let composer = middle(app.bounds("#chat-composer"));
    let grip = grip_of(&mut app, "a1");
    carry(&mut app, grip, composer, |app| assert_eq!(showing(app).0, false, "its composer shows where a split lands"));
    assert!(near(app.bounds("shell-page").x, app.bounds("#split-pane-a3").x), "the pane stayed where it was");
}

#[test]
fn the_composers_menu_comes_back_with_the_window_and_stays_shut_after_escape() {
    let mut app = mount(&scratch("menu-window"));
    open(&mut app, "Fix the build");
    app.ui.set_popup_screens(vec![zgx::scene::Rect::new(-4000., -4000., 8000., 8000.)]);
    app.ui.scene.borrow_mut().resize(1200., 260.);
    app.ui.set_window_active(true);
    app.host.window_state(&app.ui);
    app.frames(20);
    let field = "#chat-composer-dock >> role:textbox \"Message\"";
    app.click(field);
    app.type_text(field, "@");
    app.frames(20);
    let open_now = |app: &mut TestApp| {
        app.tree().lines().any(|l| l.contains("#mention-popover") && !l.contains(" hidden"))
    };
    assert!(open_now(&mut app), "typed: its menu\n{}", app.tree());
    for popups_first in [true, false] {
        if popups_first {
            app.ui.dismiss_popups();
            app.ui.set_window_active(false);
        } else {
            app.ui.set_window_active(false);
            app.frames(2);
            app.ui.dismiss_popups();
        }
        app.frames(20);
        assert!(!open_now(&mut app), "at the back: closed");
        app.ui.set_window_active(true);
        app.frames(20);
        assert!(open_now(&mut app), "back at the front: open again (popups first: {popups_first})");
    }
    app.keys("Escape");
    app.frames(20);
    assert!(!open_now(&mut app), "Escape: closed");
    std::thread::sleep(std::time::Duration::from_millis(600));
    app.ui.dismiss_popups();
    app.ui.set_window_active(false);
    app.frames(20);
    app.ui.set_window_active(true);
    app.frames(20);
    assert!(!open_now(&mut app), "dismissed stays dismissed");
}

#[test]
fn coming_back_from_settings_the_composer_doesnt_move() {
    let mut app = mount(&scratch("settings-composer"));
    app.ui.scene.borrow_mut().resize(1400., H);
    app.frames(60);
    let home = app.bounds("#chat-composer").y;
    assert!(app.host.run_command("shell.settings"));
    for _ in 0..30 {
        std::thread::sleep(std::time::Duration::from_millis(16));
        app.frame();
    }
    assert!(app.host.run_command("shell.new_chat"));
    let mut seen = Vec::new();
    for _ in 0..20 {
        std::thread::sleep(std::time::Duration::from_millis(16));
        app.frame();
        seen.push(app.bounds("#chat-composer").y);
    }
    for y in &seen {
        assert!((y - home).abs() <= 1., "at {home}, then {seen:?}");
    }
    assert!(app.host.run_command("shell.toggle_files"));
    app.frames(60);
    assert!(app.bounds("#shell-files").width > 300., "the panel opens on a new chat");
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

#[test]
fn v2_settings_keeps_commands_out_of_the_hidden_panel() {
    let root = scratch("v2-settings-panel");
    let t = root.join("templates");
    live::sync_zeron(&ui(), &t).unwrap();
    let mut app = mount_at(&compose(&t, "zeron-v2").join("shell_fixture.luau"), &root.join("state"));
    open(&mut app, "Fix the build");
    assert!(app.host.run_command("fixture.show_files"));
    app.frames(30);
    assert!(has(&mut app, "#files-pane"));
    let files = panel_active(&app, "a1").expect("Files is active");

    assert!(app.host.run_command("shell.settings"));
    app.frames(30);
    assert!(has(&mut app, "#shell-settings"));
    assert!(app.host.run_command("fixture.show_files"));
    assert_eq!(state_of(&app, "fixture_show_files_handled"), zgx_script::Value::Bool(false));
    assert!(app.host.run_command("shell.toggle_terminal"));
    assert_eq!(panel_active(&app, "a1").as_ref(), Some(&files));

    let closed = std::rc::Rc::new(std::cell::Cell::new(false));
    let asked = closed.clone();
    app.host.action("close", move |_| asked.set(true));
    assert!(app.host.run_command("shell.close"));
    assert!(closed.get());
    assert_eq!(panel_active(&app, "a1").as_ref(), Some(&files));
}

#[test]
fn zeron_v2_is_installed_as_zeron_s_and_runs_one_page() {
    let root = scratch("v2");
    let t = root.join("templates");
    live::sync_zeron(&ui(), &t).unwrap();
    let listed = live::installed(&t);
    let ids: Vec<&str> = listed.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(&ids[..2], [live::BUILTIN, "zeron-v2"]);
    assert_eq!((listed[0].name.as_str(), listed[1].name.as_str()), ("Cielon v3", "Cielon v2"));
    assert_eq!(listed[1].description, "The single-page layout from before Cielon v3.");
    assert!(listed[1].official.is_some() && !listed[1].out_of_date);
    assert!(preview::trusted_at(&t, "zeron-v2", &root.join("approvals.json")), "no consent asked of Zeron's own");
    assert!(official::verified(&t.join("zeron-v2")).is_some());

    let live_dir = compose(&t, live::BUILTIN);
    let storage = root.join("state");
    let mut app = mount_at(&live_dir.join("shell_fixture.luau"), &storage);
    open(&mut app, "Fix the build");
    let v3 = app.bounds("shell-page");
    assert!(near(v3.y, 42.), "v3's page is a card under the top bar: {v3:?}");

    compose(&t, "zeron-v2");
    app.host.reload().expect("v2 didn't load");
    app.frames(30);
    let v2 = app.bounds("shell-page");
    assert!(near(v2.y, 0.) && v2.width > v3.width, "v2's page fills its room: {v2:?} (v3's {v3:?})");
    split_right(&mut app, "Tidy the tests");
    assert_eq!(panes(&mut app), 0, "v2 has no split chats");
    assert!(app.error().is_none(), "{:?}", app.error());

    compose(&t, live::BUILTIN);
    app.host.reload().expect("v3 didn't load again");
    app.frames(30);
    open(&mut app, "Fix the build");
    assert!(near(app.bounds("shell-page").y, 42.));
}

#[test]
fn cielon_liquid_preserves_local_templates_and_restores_the_optional_sky() {
    let root = scratch("liquid-install");
    let t = root.join("templates");
    live::put(&t.join("cielon-liquid/zeron-template.json"), br#"{"name":"My local glass"}"#).unwrap();
    live::sync_zeron(&ui(), &t).unwrap();
    let id = "cielon-liquid-2";
    assert_eq!(live::chosen(&t), live::BUILTIN);
    assert_eq!(official::verified(&t.join(id)), official::find("cielon-liquid"));
    assert_eq!(std::fs::read(t.join("cielon-liquid/zeron-template.json")).unwrap(), br#"{"name":"My local glass"}"#);
    let live = compose(&t, id);
    let art = std::fs::read(live.join("assets/art/glass-sky.webp")).unwrap();
    assert!(image::load_from_memory(&art).is_ok());
    let mut app = mount_at(&live.join("shell_fixture.luau"), &root.join("state"));
    assert!(app.host.run_command("shell.new_chat"));
    assert!(app.host.run_command("fixture.wallpaper"));
    app.frames(40);
    assert!(app.find("#liquid-composer").is_some());
    assert!(app.find("#liquid-sky").is_none());
    assert!(app.find("#wallpaper-layer").is_none());

    app.host.set_state("liquid_glass_only", false.into()).unwrap();
    app.frames(40);
    assert!(app.find("#liquid-art").is_some() && app.find("#liquid-dim").is_some());
    assert!(app.find("#wallpaper-layer").is_some());
    app.host.set_state("liquid_glass_only", true.into()).unwrap();
    app.frames(40);
    assert!(app.find("#liquid-sky").is_none() && app.find("#wallpaper-layer").is_none());
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn cielon_liquid_hover_does_not_repaint_the_window() {
    let root = scratch("liquid-damage");
    let t = root.join("templates");
    live::sync_zeron(&ui(), &t).unwrap();
    let live = compose(&t, "cielon-liquid");
    let mut app = mount_at(&live.join("shell_fixture.luau"), &root.join("state"));
    assert!(app.host.run_command("shell.session_1"));
    app.frames(60);
    let (x, y) = middle(app.bounds("#liquid-composer"));
    pointer(&mut app, InputEvent::PointerMove { x, y });
    app.frames(40);
    app.ui.scene.borrow_mut().flush();
    // A full-height backdrop reader expands even a caret repaint to its entire pane.
    for (rect, _) in app.ui.scene.borrow().backdrop_filters() {
        assert!(rect.height < H * 0.8, "redundant blur over desktop glass: {rect:?}");
    }
    for step in 1..=6 {
        app.ui.dispatch_with_modifiers(InputEvent::PointerMove { x: x + 15. * step as f32, y }, Modifiers::default());
        app.frame();
        let report = app.ui.scene.borrow_mut().flush();
        let area: f32 = report.damage.iter().map(|r| r.width * r.height).sum();
        assert!(area < W * H * 0.5, "composer hover repainted {area} square points");
    }
    assert!(app.error().is_none(), "{:?}", app.error());
}

fn horizon_palette(app: &TestApp, id: &str) -> &'static cielon_theme::ThemeVariant {
    use cielon_theme::catalog::{choice_of, describe, find_builtin};
    let theme = cielon_theme::builtin_registry().variant(id).unwrap();
    let choice = choice_of(&find_builtin(&theme.family_id).unwrap());
    let library = describe(&Default::default(), &[], &choice, None);
    app.host.set_state("themes.library", crate::plugins::json_value(&library)).unwrap();
    app.ui.theme().set(if theme.appearance.is_dark() { "theme-dark" } else { "theme-light" }).unwrap();
    app.frames(30);
    theme
}

fn horizon_fill(app: &mut TestApp, selector: &str) -> Color {
    let id = app.target(selector).unwrap();
    match app.ui.scene.borrow().kind(id) {
        NodeKind::Panel { quad, .. } | NodeKind::Quad(quad) => quad.fill,
        other => panic!("{selector} paints no surface: {other:?}"),
    }
}

fn horizon_icon_color(app: &mut TestApp, selector: &str) -> Color {
    let button = app.target(selector).unwrap();
    let scene = app.ui.scene.borrow();
    let mut ink = None;
    scene.walk(button, |item| {
        if let NodeKind::Svg(svg) = scene.kind(item.id) {
            ink = svg.color();
        }
        true
    });
    ink.unwrap_or_else(|| panic!("{selector} has no tinted icon"))
}

#[test]
fn cielon_horizon_solid_composer_blends_the_selected_palette() {
    let root = scratch("horizon-composer");
    let t = root.join("templates");
    live::sync_zeron(&ui(), &t).unwrap();
    let mut app = mount_at(&compose(&t, "cielon-horizon").join("shell_fixture.luau"), &root.join("state"));
    app.click("#mission-dock-home");
    app.frames(30);
    assert!(app.find("#mission-create >> \"New Navigator\"").is_some());
    app.click("#mission-create");
    app.frames(30);
    assert!(app.find("#chat-home").is_some());
    assert_eq!(state_of(&app, "navigator_new_kind"), zgx_script::Value::from("navigator"));
    assert_horizon_dock_only(&mut app);
    // The wallpaper exposes the composer's tray, which uses the same fill as the input.
    assert!(app.host.run_command("fixture.wallpaper"));
    for id in ["cielon-dark", "cielon-light", "nord", "catppuccin-mocha"] {
        let theme = horizon_palette(&app, id);
        let p = &theme.colors;
        let dark = theme.appearance.is_dark();
        let bg = if dark { p.card.mix(p.raised, 0.18) } else { p.card };
        let expected = Color(bg.r, bg.g, bg.b, bg.a);
        assert!(p.text.contrast(bg) >= 4.5, "{id} composer text");
        // Solid Horizon must agree across the material's tint and solid token paths.
        for frosted in [true, false] {
            app.host.set_state("frosted", frosted.into()).unwrap();
            app.frames(25);
            assert_eq!(horizon_fill(&mut app, ".composer-tray"), expected, "{id}, frosted={frosted}");
            if dark {
                assert_eq!(horizon_fill(&mut app, "#home-kind-segmented"), expected, "{id} mode switcher");
            }
        }
    }
    assert!(app.error().is_none(), "{:?}", app.error());
}

fn open_appearance(app: &mut TestApp) {
    assert!(app.host.run_command("shell.settings"));
    app.frames(25);
    app.click("#settings-nav >> role:tab \"Appearance\"");
    app.frames(25);
    assert!(app.shown("#setting-accented"), "{:?}", app.error());
}

#[test]
fn cielon_horizon_mission_control_follows_the_app_accent() {
    use zgx::theme::{tok, token};
    let root = scratch("mission-accent");
    let t = root.join("templates");
    live::sync_zeron(&ui(), &t).unwrap();
    let mut app = mount_at(&compose(&t, "cielon-horizon").join("shell_fixture.luau"), &root.join("state"));
    let theme = app.ui.theme().clone();
    let check = |app: &mut TestApp, bg: Color| {
        assert_eq!(horizon_fill(app, "#mission-dock-face-new"), bg);
        assert_eq!(horizon_icon_color(app, "#mission-dock-new"), theme.color(tok::ACCENT_TEXT));
        let sky = app.target("#mission-sky").unwrap();
        let rgba = [bg.0, bg.1, bg.2, bg.3].map(|v| v as f32 / 255.);
        assert_eq!(app.ui.scene.borrow().shader_uniforms(sky).params[0], rgba);
    };
    assert!(app.host.run_command("horizon.mission_control"));
    for id in ["cielon-dark", "cielon-light"] {
        horizon_palette(&app, id);
        check(&mut app, theme.color(tok::ACCENT));
    }
    open_appearance(&mut app);
    app.click("#setting-accent >> role:radio \"Orange\"");
    assert_eq!(state_of(&app, "accent"), "orange".into());
    assert!(app.host.run_command("horizon.mission_control"));
    for id in ["cielon-light", "cielon-dark"] {
        horizon_palette(&app, id);
        let orange = theme.get(token("zeron.accents.orange")).color().unwrap();
        assert_ne!(orange, theme.color(tok::ACCENT));
        check(&mut app, orange);
    }
    // Check live updates while the same dock and sky remain mounted.
    app.host.set_state("accent", "pink".into()).unwrap();
    app.frames(25);
    check(&mut app, theme.get(token("zeron.accents.pink")).color().unwrap());
    assert!(app.host.run_command("horizon.design"));
    app.frames(25);
    assert!(app.shown("#mission-design"));
    for i in 0..=6 {
        assert!(app.find(&format!("#mission-swatch-{i}")).is_none());
    }
    app.click("#mission-apply");
    app.frames(25);
    assert_eq!(state_of(&app, "accent"), "pink".into());
    check(&mut app, theme.get(token("zeron.accents.pink")).color().unwrap());
    app.host.set_state("accent", "default".into()).unwrap();
    app.frames(25);
    check(&mut app, theme.color(tok::ACCENT));
    assert_eq!(app.error(), None);
}

fn assert_horizon_dock_only(app: &mut TestApp) {
    assert!(app.find("#mission-dock").is_some());
    assert!(app.bounds("#horizon-constellation-rail").width < 1.);
    assert!(app.bounds("#shell-sidebar").width < 1.);
}

fn assert_horizon_dock_on_card(app: &mut TestApp) -> Rect {
    let card = app.bounds("#shell-page-card");
    let dock = app.bounds("#mission-dock");
    assert!(app.shown("#shell-page-card") && app.shown("#mission-dock"));
    assert!(near(card.y + card.height, app.bounds("#shell").height - 5.), "workspace must reach the window inset: {card:?}");
    assert!(near(middle(card).0, middle(dock).0), "dock {dock:?} centered on {card:?}");
    assert!(card.y < dock.y && dock.y + dock.height < card.y + card.height, "dock {dock:?} over {card:?}");
    card
}

#[test]
fn cielon_horizon_home_and_mission_control_extend_behind_the_floating_dock() {
    let root = scratch("horizon-home-dock");
    let t = root.join("templates");
    live::sync_zeron(&ui(), &t).unwrap();
    let mut app = mount_at(&compose(&t, "cielon-horizon").join("shell_fixture.luau"), &root.join("state"));
    assert!(app.host.run_command("shell.new_chat"));
    assert!(app.host.run_command("fixture.wallpaper"));
    for id in ["cielon-dark", "cielon-light", "nord"] {
        let theme = horizon_palette(&app, id);
        let card = assert_horizon_dock_on_card(&mut app);
        let art = app.bounds("#wallpaper-layer");
        assert!(near(art.y, card.y) && near(art.height, card.height), "{id} wallpaper {art:?} on {card:?}");
        let p = &theme.colors;
        let window = if id == "cielon-dark" { p.card } else { p.shell };
        assert_eq!(horizon_fill(&mut app, "#shell"), Color(window.r, window.g, window.b, window.a), "{id}");
        assert_eq!(horizon_fill(&mut app, "#shell-page-card"), Color(p.card.r, p.card.g, p.card.b, p.card.a), "{id}");
    }
    app.click("#mission-dock-home");
    app.frames(30);
    let card = assert_horizon_dock_on_card(&mut app);
    assert_eq!(app.bounds("#mission-control"), card);

    app.host.set_state("horizon_chat_opacity", 78.0.into()).unwrap();
    for desktop in [false, true] {
        app.host.set_state("horizon_glass_only", desktop.into()).unwrap();
        app.frames(30);
        assert_eq!(app.find("#liquid-sky").is_some(), !desktop);
        assert_eq!(horizon_fill(&mut app, "#shell-page-card").3, 0, "glass lets the backdrop show through");
        assert_eq!(assert_horizon_dock_on_card(&mut app), card);
    }
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn cielon_horizon_session_reserves_composer_clearance_only_with_the_floating_dock() {
    let root = scratch("horizon-session-dock");
    let t = root.join("templates");
    live::sync_zeron(&ui(), &t).unwrap();
    let mut app = mount_at(&compose(&t, "cielon-horizon").join("shell_fixture.luau"), &root.join("state"));
    assert!(app.host.run_command("shell.session_1"));
    app.frames(35);
    let card = assert_horizon_dock_on_card(&mut app);
    let dock = app.bounds("#mission-dock");
    let composer = app.bounds("#chat-composer");
    assert!(composer.height > 0. && composer.y + composer.height <= dock.y, "composer {composer:?}, dock {dock:?}");
    assert!(near(app.bounds("#shell-page").height, card.height - 68.));

    app.host.set_state("mission_dock_in_chats", false.into()).unwrap();
    app.frames(30);
    assert!(app.find("#mission-dock").is_none());
    assert_eq!(app.bounds("#shell-page-card"), card);
    assert_eq!(app.bounds("#shell-page"), card);
    let lowered = app.bounds("#chat-composer");
    assert!(near(lowered.y + lowered.height, composer.y + composer.height + 68.), "{composer:?} to {lowered:?}");
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn cielon_horizon_mission_dock_wave_keeps_click_targets_still() {
    let root = scratch("mission-dock-wave");
    let t = root.join("templates");
    live::sync_zeron(&ui(), &t).unwrap();
    let mut app = mount_at(&compose(&t, "cielon-horizon").join("shell_fixture.luau"), &root.join("state"));
    assert!(app.host.run_command("horizon.mission_control"));
    app.frames(30);
    assert!(app.error().is_none(), "{:?}", app.error());
    let button = app.find("#mission-dock-new").unwrap();
    let hit = app.ui.scene.borrow().hit_bounds(button);
    let faces = |app: &mut TestApp| {
        ["home", "navigators", "new", "chats", "settings"].map(|id| {
            let face = app.find(&format!("#mission-dock-face-{id}")).unwrap();
            app.ui.scene.borrow().transformed_bounds(face)
        })
    };
    let rest = faces(&mut app);
    assert_eq!(rest[2], hit);
    app.hover("#mission-dock-new");
    app.frames(18);
    let raised = faces(&mut app);
    assert_eq!(app.ui.scene.borrow().hit_bounds(button), hit);
    assert!(raised[2].width > rest[2].width * 1.2 && raised[2].y < rest[2].y - 9., "{raised:?}");
    let face = app.target("#mission-dock-face-new").unwrap();
    let visible = app.ui.scene.borrow().visible_bounds(face).unwrap();
    assert!(near(visible.y, raised[2].y), "the dock must not clip the lifted icon: {visible:?} vs {:?}", raised[2]);
    for [near, far] in [[1, 0], [3, 4]] {
        assert!(raised[2].width > raised[near].width && raised[near].width > raised[far].width, "{raised:?}");
    }
    // Moving across the dock should retarget the wave, even before it has settled.
    app.hover("#mission-dock-home");
    app.frames(3);
    app.hover("#mission-dock-settings");
    app.frames(22);
    let right = faces(&mut app);
    assert!(right[4].width > right[3].width && right[3].width > right[2].width, "{right:?}");
    pointer(&mut app, InputEvent::PointerMove { x: 5., y: 5. });
    app.frames(36);
    assert_eq!(faces(&mut app), rest);
    app.host.set_state("motion_reduce", true.into()).unwrap();
    app.hover("#mission-dock-new");
    app.frames(20);
    assert_eq!(faces(&mut app), rest);
    app.click("#mission-dock-new");
    app.frames(30);
    assert!(app.find("#chat-home").is_some());
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn cielon_horizon_mission_dock_wave_respects_customization() {
    let root = scratch("mission-dock-custom");
    let t = root.join("templates");
    live::sync_zeron(&ui(), &t).unwrap();
    let fixture = compose(&t, "cielon-horizon").join("shell_fixture.luau");
    let storage = root.join("state");
    let app = mount_at(&fixture, &storage);
    let old = zgx_script::Value::from_json(r#"{"projects":true,"chats":true,"settings":true}"#).unwrap();
    app.host.set_state("mission_dock_shortcuts", old).unwrap();
    app.host.save();
    drop(app);

    let mut app = mount_at(&fixture, &storage);
    assert!(state_of(&app, "mission_dock_shortcuts").field("navigators").is_none());
    assert!(app.shown("#mission-dock-navigators"));
    assert!(app.host.run_command("horizon.design"));
    app.frames(25);
    assert!(app.shown("#mission-dock-navigators"));
    app.click("#mission-show-wave");
    app.click("#mission-apply");
    app.frames(25);
    assert_eq!(state_of(&app, "mission_dock_wave"), false.into());
    let face_width = |app: &mut TestApp| {
        let id = app.find("#mission-dock-face-new").unwrap();
        app.ui.scene.borrow().transformed_bounds(id).width
    };
    let rest = face_width(&mut app);
    app.hover("#mission-dock-new");
    app.frames(22);
    assert_eq!(face_width(&mut app), rest);

    assert!(app.host.run_command("horizon.design"));
    app.frames(25);
    app.click("#mission-show-navigators");
    app.click("#mission-show-wave");
    app.click("#mission-apply");
    app.frames(25);
    assert!(app.find("#mission-dock-navigators").is_none());
    assert_eq!(state_of(&app, "mission_dock_shortcuts").field("navigators"), Some(&false.into()));
    app.hover("#mission-dock-home");
    app.frames(22);
    // With Navigators hidden, Quick prompt should now be Home's immediate neighbor.
    assert!(face_width(&mut app) > rest * 1.1);
    app.hover("#mission-dock-new");
    app.frames(22);
    let lifted = face_width(&mut app);
    let (x, y) = middle(app.bounds("#mission-dock-new"));
    let button = PointerButton::Primary;
    pointer(&mut app, InputEvent::PointerDown { x, y, button });
    app.frames(8);
    assert!(face_width(&mut app) < lifted);
    pointer(&mut app, InputEvent::PointerUp { x, y, button });
    app.frames(25);
    assert!(app.find("#chat-home").is_some());
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn cielon_horizon_mission_control_follows_real_sessions_and_drafts() {
    let root = scratch("mission-home");
    let t = root.join("templates");
    live::sync_zeron(&ui(), &t).unwrap();
    let mut app = mount_at(&compose(&t, "cielon-horizon").join("shell_fixture.luau"), &root.join("state"));
    assert!(app.host.run_command("horizon.mission_control"));
    app.frames(30);
    assert!(app.error().is_none(), "{:?}", app.error());
    assert!(app.find("#mission-control").is_some(), "{}", full_tree(&mut app));
    assert!(app.find("#mission-empty").is_some());
    assert_horizon_dock_only(&mut app);
    assert!(app.host.run_command("navigator_chats"));
    app.frames(30);
    assert!(app.error().is_none(), "{:?}", app.error());
    for selector in ["#mission-card-nav1", "#mission-card-nav2", "#mission-dock", "#mission-projects", "#mission-agents"] {
        let b = app.bounds(selector);
        assert!(b.width > 12. && b.y > 0. && b.y + b.height <= H, "{selector} {b:?}");
    }
    assert!(app.find("#mission-next").is_none(), "two cards fit");
    app.click("#mission-projects");
    app.frames(22);
    app.click("#mission-project-atlas");
    app.frames(22);
    assert!(app.find("#mission-card-nav2").is_none());
    app.click("#mission-agents");
    app.frames(20);
    assert!(app.find("#mission-agent-nav1").is_some());
    app.click("#mission-agent-nav1");
    app.frames(32);
    assert_eq!(state_of(&app, "horizon_observatory_open"), zgx_script::Value::Bool(false));
    assert_horizon_dock_only(&mut app);
    app.click("#mission-dock-home");
    app.frames(35);
    app.click("#mission-navigators");
    app.frames(20);
    app.click("#mission-gallery");
    app.frames(25);
    assert!(app.find("#mission-gallery-nav1").is_some());
    assert!(app.find("#mission-gallery-nav2").is_none());
    app.click("#mission-gallery-nav1");
    app.frames(40);
    assert!(app.find("#horizon-observatory").is_some(), "{:?}", app.error());
    assert_horizon_dock_only(&mut app);
    app.click("#mission-dock-home");
    app.frames(35);
    assert!(app.find("#mission-card-nav1").is_some());
    app.click("#mission-dock-new");
    app.frames(35);
    assert!(app.find("#chat-home").is_some());
    assert!(app.find("#mission-control").is_none());
    assert_horizon_dock_only(&mut app);
    app.click("#mission-dock-home");
    app.frames(25);
    assert!(app.find("#mission-control").is_some());
    app.click("#mission-dock-chats");
    app.frames(25);
    assert!(app.find("#mission-recent").is_some());
    app.keys("Escape");
    app.frames(25);
    assert_eq!(state_of(&app, "mission_conversations"), zgx_script::Value::Bool(false));
    assert!(app.host.run_command("horizon.design"));
    app.frames(25);
    app.click("#mission-show-chats");
    app.click("#mission-apply");
    app.frames(25);
    assert!(app.find("#mission-dock-chats").is_none());
    assert!(app.host.run_command("shell.new_chat"));
    app.frames(30);
    assert!(app.find("#chat-home").is_some());
    assert_horizon_dock_only(&mut app);
    assert!(app.error().is_none(), "{:?}", app.error());
}

fn horizon_navigators(label: &str) -> (TestApp, serde_json::Value) {
    let root = scratch(label);
    let t = root.join("templates");
    live::sync_zeron(&ui(), &t).unwrap();
    let app = mount_at(&compose(&t, "cielon-horizon").join("shell_fixture.luau"), &root.join("state"));
    let avatar = "navigator_agent_01_glacier_blue";
    let now = serde_json::json!({
        "state": "ready",
        "projects": [{ "id": "p", "name": "Cielon", "device": "mac", "path": "/tmp/cielon", "created": 1 }],
        "chats": [
            { "id": "nav1", "kind": "navigator", "title": "Run checks", "project": "p", "updated": 3,
              "status": "working", "navigator": { "avatar": avatar, "name": "Nova", "accentHue": 0,
                "crewPresetId": "cross-review", "workerAccess": "readOnly", "requireReviewer": false } },
            { "id": "nav2", "kind": "navigator", "title": "Review changes", "project": "p", "updated": 2,
              "status": "approval", "navigator": { "avatar": avatar, "name": "Sage", "accentHue": 120 } },
            { "id": "nav3", "kind": "navigator", "title": "Draft notes", "project": "p", "updated": 1,
              "navigator_avatar": avatar }
        ],
        "children": {}, "devices": [], "archived": [], "places": { "pinned": [], "sections": [] }
    });
    app.host.set_state("sessions", crate::plugins::json_value(&now)).unwrap();
    assert!(app.host.run_command("horizon.mission_control"));
    app.frames(35);
    assert!(app.error().is_none(), "{:?}", app.error());
    (app, now)
}

#[test]
fn cielon_horizon_navigators_dock_opens_latest_visible_then_keeps_the_active_fleet() {
    use zgx::theme::tok;
    let (mut app, mut now) = horizon_navigators("mission-dock-latest");
    now["chats"][1]["updated"] = 10.into();
    now["chats"][2]["updated"] = 20.into();
    app.host.set_state("sessions", crate::plugins::json_value(&now)).unwrap();
    let allowed = zgx_script::Value::from_json(r#"{"nav1":true,"nav2":true}"#).unwrap();
    app.host.set_state("screens/shell/streamer.luau::streamer_mode_allowed_chats", allowed).unwrap();
    app.host.set_state("screens/shell/streamer.luau::streamer_mode_active", true.into()).unwrap();
    app.frames(30);
    let button = "#mission-dock-navigators";
    let theme = app.ui.theme().clone();
    assert_eq!(horizon_icon_color(&mut app, button), horizon_icon_color(&mut app, "#mission-dock-chats"));
    app.click(button);
    app.frames(40);
    assert!(app.shown("#horizon-observatory"), "{:?}", app.error());
    assert_eq!(state_of(&app, "fixture_open_chat"), "nav2".into());
    pointer(&mut app, InputEvent::PointerMove { x: 5., y: 5. });
    for id in ["cielon-dark", "cielon-light"] {
        horizon_palette(&app, id);
        assert_eq!(horizon_icon_color(&mut app, button), theme.color(tok::ACCENT));
        assert_eq!(horizon_fill(&mut app, "#mission-dock-face-navigators"), theme.color(tok::HOVER));
    }

    // A newer update elsewhere must not displace the current Navigator.
    now["chats"][0]["updated"] = 30.into();
    app.host.set_state("sessions", crate::plugins::json_value(&now)).unwrap();
    app.frames(20);
    app.click(button);
    app.frames(25);
    assert!(app.shown("#horizon-observatory"));
    assert_eq!(state_of(&app, "fixture_open_chat"), "nav2".into());
    assert!(app.host.run_command("horizon.toggle_deck"));
    app.frames(30);
    assert!(!app.shown("#horizon-observatory"));
    app.click(button);
    app.frames(35);
    assert!(app.shown("#horizon-observatory"));
    assert_eq!(state_of(&app, "fixture_open_chat"), "nav2".into());
    assert_eq!(app.error(), None);
}

#[test]
fn cielon_horizon_navigators_dock_starts_a_navigator_draft_without_a_fleet() {
    let root = scratch("mission-dock-no-navigators");
    let t = root.join("templates");
    live::sync_zeron(&ui(), &t).unwrap();
    let mut app = mount_at(&compose(&t, "cielon-horizon").join("shell_fixture.luau"), &root.join("state"));
    app.click("#mission-dock-home");
    app.frames(25);
    assert!(app.shown("#mission-empty"));
    app.click("#mission-dock-navigators");
    app.frames(30);
    assert!(app.shown("#chat-home"));
    assert_eq!(state_of(&app, "navigator_new_kind"), "navigator".into());
    assert_eq!(app.error(), None);
}

#[test]
fn cielon_horizon_notifications_and_dock_track_decisions_and_open_the_owning_chat() {
    use zgx::theme::tok;
    let (mut app, mut now) = horizon_navigators("mission-notifications");
    let theme = app.ui.theme().clone();
    let bell = "#horizon-notifications";
    let badge = "#horizon-notifications-badge";
    let panel = "#horizon-notifications-popover";
    assert!(app.shown("#titlebar-actions >> #horizon-notifications"));
    assert!(app.shown("#horizon-notifications-badge >> \"1\""));
    assert_eq!(horizon_fill(&mut app, badge), theme.color(tok::WARNING));
    let (button, count) = (app.bounds(bell), app.bounds(badge));
    assert_eq!(count.height, 13.);
    assert!(near(count.y, button.y - 2.) && near(count.x + count.width, button.x + button.width + 2.));
    for id in ["home", "navigators"] {
        let dot = format!("#mission-dock-badge-{id}");
        let (face, mark) = (app.bounds(&format!("#mission-dock-face-{id}")), app.bounds(&dot));
        assert_eq!((mark.width, mark.height), (7., 7.));
        assert!(near(mark.y, face.y + 6.) && near(mark.x + mark.width, face.x + face.width - 6.));
        assert_eq!(horizon_fill(&mut app, &dot), theme.color(tok::WARNING));
    }

    app.click(bell);
    app.frames(25);
    assert!(app.shown(panel), "{:?}", app.error());
    assert_eq!(app.bounds(panel).width, 320.);
    assert!(app.shown("#horizon-notifications-mission"));
    assert!(!app.shown("#horizon-notifications-inbox"));
    assert!(app.shown("#horizon-notifications-popover >> \"Needs your attention\""));
    for text in ["Review changes", "Needs review", "Sage · Cielon"] {
        assert!(app.shown(&format!("#horizon-notification-nav2 >> \"{text}\"")), "{text}");
    }
    assert_eq!(horizon_portrait_shift(&mut app, "#horizon-notification-nav2"), Some(-100));
    app.click("#horizon-notification-nav2");
    app.frames(35);
    assert!(!app.shown(panel));
    assert_eq!(state_of(&app, "fixture_open_chat"), "nav2".into());
    assert!(!app.shown("#horizon-observatory"));

    assert!(app.host.run_command("horizon.notifications"));
    app.frames(25);
    assert!(app.shown(panel));
    now["chats"][1]["status"] = "done".into();
    app.host.set_state("sessions", crate::plugins::json_value(&now)).unwrap();
    app.frames(25);
    assert!(app.shown("#horizon-notifications-empty >> \"You're all caught up\""));
    for gone in [badge, "#horizon-notification-nav2", "#horizon-notifications-mission", "#mission-dock-badge-home"] {
        assert!(!app.shown(gone), "{gone}");
    }
    let working = "#mission-dock-badge-navigators";
    assert_eq!(app.bounds(working).width, 6.);
    assert_eq!(horizon_fill(&mut app, working), theme.color(tok::ACCENT));
    now["chats"][0]["status"] = "done".into();
    app.host.set_state("sessions", crate::plugins::json_value(&now)).unwrap();
    app.frames(25);
    assert!(!app.shown(working));
    assert_eq!(app.error(), None);
}

#[test]
fn cielon_horizon_notifications_open_blocked_workers_in_their_own_fleet() {
    let (mut app, mut now) = horizon_navigators("mission-notifications-worker");
    now["children"]["nav3"] = serde_json::json!([
        {"id": "worker", "parent": "nav3", "title": "Check references", "status": "blocked", "updated": 1}
    ]);
    app.host.set_state("sessions", crate::plugins::json_value(&now)).unwrap();
    app.frames(25);
    app.click("#horizon-notifications");
    app.frames(25);
    assert!(app.shown("#horizon-notification-worker >> \"Blocked\""));
    assert!(text_box(&mut app, "#horizon-notification-worker", "Draft notes").is_some());
    app.click("#horizon-notification-worker");
    app.frames(30);
    assert_eq!(state_of(&app, "fixture_open_chat"), "worker".into());
    assert!(!app.shown("#horizon-notifications-popover"));
    assert!(!app.shown("#horizon-observatory"));
    app.click("#mission-dock-navigators");
    app.frames(35);
    assert!(app.shown("#horizon-observatory"));
    assert_eq!(state_of(&app, "fixture_open_chat"), "nav3".into());
    assert_eq!(app.error(), None);
}

#[test]
fn cielon_horizon_notifications_count_inbox_and_all_projects_but_respect_streamer_mode() {
    use zgx::theme::tok;
    let (mut app, mut now) = horizon_navigators("mission-notifications-inbox");
    now["chats"][1]["project"] = serde_json::Value::Null;
    app.host.set_state("sessions", crate::plugins::json_value(&now)).unwrap();
    assert!(app.host.run_command("settings_stub.sign_in"));
    app.frames(25);
    let inbox = serde_json::json!({"org_id":"org_1", "state":"ready", "unread_count":2, "notifications":[]});
    app.host.set_state("multiplayer.inbox", crate::plugins::json_value(&inbox)).unwrap();
    app.click("#mission-projects");
    app.frames(20);
    app.click("#mission-project-p");
    app.frames(25);
    assert!(!app.shown("#mission-review-nav2"));
    assert!(app.shown("#mission-dock-badge-home"));
    assert!(app.shown("#horizon-notifications-badge >> \"3\""));
    app.click("#horizon-notifications");
    app.frames(25);
    assert!(app.shown("#horizon-notification-nav2"));
    assert!(app.shown("#horizon-notifications-inbox >> \"2\""));
    assert!(app.shown("#horizon-notifications-popover >> \"3\""));

    let streamer = "screens/shell/streamer.luau::streamer_mode_active";
    app.host.set_state(streamer, true.into()).unwrap();
    app.frames(30);
    assert!(!app.shown("#horizon-notifications-badge"));
    assert!(!app.shown("#mission-dock-badge-home"));
    assert!(!app.shown("#mission-dock-badge-navigators"));
    assert!(!app.shown("#horizon-notifications-inbox"));
    assert!(!app.shown("#horizon-notification-nav2"));
    assert!(app.shown("#horizon-notifications-empty"));

    now["chats"][1]["status"] = "done".into();
    app.host.set_state("sessions", crate::plugins::json_value(&now)).unwrap();
    app.host.set_state(streamer, false.into()).unwrap();
    app.frames(30);
    assert!(!app.shown("#horizon-notifications-empty"));
    assert!(app.shown("#horizon-notifications-badge >> \"2\""));
    assert_eq!(horizon_fill(&mut app, "#horizon-notifications-badge"), app.ui.theme().color(tok::ACCENT));
    app.click("#horizon-notifications-inbox");
    app.frames(30);
    assert!(!app.shown("#horizon-notifications-popover"));
    assert!(app.shown("#inbox-modal-body"), "{:?}", app.error());
    assert_eq!(app.error(), None);
}

#[test]
fn cielon_horizon_navigator_edit_button_is_inset_from_the_card_corner() {
    let (mut app, _) = horizon_navigators("horizon-card-inset");
    for id in ["nav1", "nav2", "nav3"] {
        let card = format!("#mission-card-{id}");
        let edit = format!("#mission-card-edit-{id}");
        app.hover(&card);
        app.frames(22);
        assert!(app.shown(&edit), "{id}");
        let (card, edit) = (app.bounds(&card), app.bounds(&edit));
        assert!(near(edit.y - card.y, 12.), "{id} top inset of {edit:?} in {card:?}");
        assert!(near(card.x + card.width - edit.x - edit.width, 12.), "{id} right inset of {edit:?} in {card:?}");
    }
    assert!(app.error().is_none(), "{:?}", app.error());
}

fn horizon_portrait_shift(app: &mut TestApp, scope: &str) -> Option<i32> {
    let id = app.target(scope).unwrap();
    let scene = app.ui.scene.borrow();
    let mut portraits = Vec::new();
    scene.walk(id, |item| {
        if let NodeKind::Image(_) = scene.kind(item.id) {
            // ui.image puts its layer on a wrapper around the decoded bitmap.
            let tint = std::iter::once(item.id)
                .chain(scene.ancestors(item.id))
                .take_while(|&n| n != id)
                .find_map(|n| scene.layer_shader(n).filter(|l| l.shader.is_some()));
            portraits.push(tint.map(|layer| {
                let [radians, enabled, _, _] = layer.uniforms.params[0];
                assert_eq!(enabled, 1., "{scope}");
                radians.to_degrees().round() as i32
            }));
        }
        true
    });
    assert_eq!(portraits.len(), 1, "expected one portrait under {scope}");
    portraits[0]
}

const GLACIER_SKY: [u32; 4] = [0xa1dcff, 0x487ce3, 0x473690, 0x151933];

fn assert_horizon_card_sky(app: &mut TestApp, nav: &str, colors: [u32; 4]) {
    let sky = app.target(&format!("#mission-card-sky-{nav}")).unwrap();
    let actual = app.ui.scene.borrow().shader_uniforms(sky).params;
    let expected = colors.map(|rgb| {
        let [_, r, g, b] = rgb.to_be_bytes();
        [r, g, b, 255].map(|v| v as f32 / 255.)
    });
    assert_eq!(actual, expected, "sky for {nav}");
}

fn assert_horizon_captain(app: &mut TestApp, name: &str, shift: Option<i32>, glow: [f32; 3]) {
    assert_eq!(app.text("#horizon-obs-captain"), name);
    assert!(text_box(app, "#horizon-obs-mission-pill", name).is_some());
    assert_eq!(horizon_portrait_shift(app, "#horizon-obs-captain"), shift);
    for selector in ["#horizon-chart", "#horizon-instrument"] {
        let id = app.target(selector).unwrap();
        let params = app.ui.scene.borrow().shader_uniforms(id).params[0];
        assert_eq!(params[..3], glow, "{selector} for {name}");
    }
}

#[test]
fn cielon_horizon_navigator_identity_follows_each_chat_with_the_same_portrait() {
    let (mut app, mut now) = horizon_navigators("horizon-captains");
    let fleet = [("nav1", "Nova", Some(140)), ("nav2", "Sage", Some(-100)), ("nav3", "Atlas", None)];
    for (id, name, shift) in fleet {
        let card = format!("#mission-card-{id}");
        assert!(app.find(&format!("{card} >> \"{name}\"")).is_some(), "{card} {name}");
        assert_eq!(horizon_portrait_shift(&mut app, &card), shift, "{name}");
    }
    assert_horizon_card_sky(&mut app, "nav1", [0xf9a4a4, 0xdd3636, 0x794225, 0x281313]);
    assert_horizon_card_sky(&mut app, "nav2", [0xa4f9a4, 0x36dd36, 0x257942, 0x132813]);
    assert_horizon_card_sky(&mut app, "nav3", GLACIER_SKY);
    assert!(text_box(&mut app, "#mission-review-nav2", "Sage").is_some());
    app.click("#mission-agents");
    app.frames(20);
    assert!(text_box(&mut app, "#mission-agent-nav1", "Nova").is_some());
    app.click("#mission-navigators");
    app.frames(20);
    app.click("#mission-gallery");
    app.frames(25);
    for (id, name, shift) in fleet {
        let tile = format!("#mission-gallery-{id}");
        assert_eq!(app.text(&tile), name);
        assert_eq!(horizon_portrait_shift(&mut app, &tile), shift);
    }
    app.click("#mission-gallery-nav1");
    app.frames(30);
    assert_horizon_captain(&mut app, "Nova", Some(140), [0.964, 0.316, 0.316]);

    // A feed update must recolor the mounted hub, even when its image URL and chat ID stay put.
    let hub = app.target("#horizon-instrument").unwrap();
    now["chats"][0]["navigator"]["name"] = "Indigo".into();
    now["chats"][0]["navigator"]["accentHue"] = 240.into();
    app.host.set_state("sessions", crate::plugins::json_value(&now)).unwrap();
    app.frames(20);
    assert_eq!(app.target("#horizon-instrument").unwrap(), hub);
    assert_horizon_captain(&mut app, "Indigo", Some(20), [0.316, 0.316, 0.964]);
    app.click("#mission-dock-home");
    app.frames(30);
    app.click("#mission-card-nav2");
    app.frames(30);
    assert_horizon_captain(&mut app, "Sage", Some(-100), [0.316, 0.964, 0.316]);
    app.click("#mission-dock-home");
    app.frames(30);
    app.click("#mission-card-nav3");
    app.frames(30);
    assert_horizon_captain(&mut app, "Atlas", None, [0.24, 0.85, 1.]);
    assert!(app.error().is_none(), "{:?}", app.error());
}

fn horizon_identity_writes(app: &TestApp) -> Vec<serde_json::Value> {
    state_of(app, "settings_stub_calls")
        .list()
        .iter()
        .filter_map(|entry| {
            let zgx_script::Value::Str(s) = entry else { return None };
            let payload = s.strip_prefix("sessions.set_navigator:")?;
            payload.starts_with('{').then(|| serde_json::from_str(payload).unwrap())
        })
        .collect()
}

#[test]
fn cielon_horizon_navigator_identity_dialog_saves_and_resets_independent_fields() {
    let (mut app, mut now) = horizon_navigators("horizon-edit-navigator");
    let edit = |app: &mut TestApp| {
        app.hover("#mission-card-nav1");
        app.frames(22);
        assert!(app.shown("#mission-card-edit-nav1"));
        app.click("#mission-card-edit-nav1");
        app.frames(24);
        assert!(app.shown("#mission-edit-navigator-dialog"), "{:?}", app.error());
        assert!(app.find("#horizon-observatory").is_none(), "edit must not open the card");
        assert!(app.find("#mission-edit-navigator-dialog >> role:slider").is_some());
    };
    let save = |app: &mut TestApp, n: usize| {
        app.click("#mission-edit-navigator-save");
        app.frames(25);
        assert!(!app.shown("#mission-edit-navigator-dialog"), "{:?}", app.error());
        let writes = horizon_identity_writes(app);
        assert_eq!(writes.len(), n);
        let last = writes.last().unwrap();
        assert_eq!(last["kind"], "navigator");
        assert_eq!(last["id"], "nav1");
        last["navigator"].clone()
    };
    edit(&mut app);
    assert_eq!(app.text("#navigator-identity-preview"), "Nova");
    app.fill("#navigator-name-input", "  Sky    Lantern  ");
    app.click("#navigator-color-try-another");
    app.frames(10);
    let another = horizon_portrait_shift(&mut app, "#navigator-identity-preview");
    assert!(another.is_some() && another != Some(140));
    app.click("#navigator-color-swatch-2");
    app.frames(10);
    let shift = horizon_portrait_shift(&mut app, "#navigator-identity-preview").unwrap();
    let hue = (220 + shift).rem_euclid(360);

    // An unrelated setting may change while the sheet is open.
    now["chats"][0]["navigator"]["maxConcurrentWorkers"] = 6.into();
    app.host.set_state("sessions", crate::plugins::json_value(&now)).unwrap();
    app.frames(8);
    let mut expected = now["chats"][0]["navigator"].clone();
    expected["name"] = "Sky Lantern".into();
    expected["accentHue"] = hue.into();
    let saved = save(&mut app, 1);
    assert_eq!(saved, expected);

    // The settings stub records writes. Feed each response back as the engine would.
    now["chats"][0]["navigator"] = saved;
    app.host.set_state("sessions", crate::plugins::json_value(&now)).unwrap();
    app.frames(15);
    assert!(app.find("#mission-card-nav1 >> \"Sky Lantern\"").is_some());
    assert_eq!(horizon_portrait_shift(&mut app, "#mission-card-nav1"), Some(shift));
    edit(&mut app);
    app.click("#navigator-color-reset");
    app.frames(8);
    assert_eq!(horizon_portrait_shift(&mut app, "#navigator-identity-preview"), None);
    expected.as_object_mut().unwrap().remove("accentHue");
    let reset = save(&mut app, 2);
    assert_eq!(reset, expected);
    now["chats"][0]["navigator"] = reset;
    app.host.set_state("sessions", crate::plugins::json_value(&now)).unwrap();
    app.frames(15);
    assert_horizon_card_sky(&mut app, "nav1", GLACIER_SKY);
    assert_eq!(horizon_portrait_shift(&mut app, "#mission-card-nav1"), None);
    edit(&mut app);
    app.fill("#navigator-name-input", "   ");
    app.fill("#navigator-color-hex", "#ff0000");
    app.frames(8);
    assert_eq!(app.text("#navigator-identity-preview"), "Atlas");
    expected.as_object_mut().unwrap().remove("name");
    expected["accentHue"] = 0.into();
    assert_eq!(save(&mut app, 3), expected);
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn cielon_horizon_navigator_identity_menu_routes_share_the_editor() {
    let (mut app, mut now) = horizon_navigators("horizon-identity-routes");
    let menu = |app: &mut TestApp, selector: &str, open: &str| {
        let id = app.target(selector).unwrap();
        let point = middle(app.ui.scene.borrow().hit_bounds(id));
        zgx_script::driver::right_click_at(&mut app.ui, point);
        app.frames(18);
        assert!(app.find(&format!("role:menuitem \"{open}\"")).is_some(), "{selector} {:?}", app.error());
        app.click("role:menuitem \"Rename & color…\"");
    };
    let cancel = |app: &mut TestApp, name: &str| {
        app.frames(30);
        assert!(app.shown("#mission-edit-navigator-dialog"), "{:?}", app.error());
        assert_eq!(app.text("#navigator-identity-preview"), name);
        app.keys("Escape");
        app.frames(20);
        assert!(!app.shown("#mission-edit-navigator-dialog"));
        assert!(horizon_identity_writes(app).is_empty());
    };

    menu(&mut app, "#mission-card-nav1", "Open Navigator");
    cancel(&mut app, "Nova");
    app.click("#mission-gallery");
    app.frames(25);
    menu(&mut app, "#mission-gallery-nav2", "Open Navigator");
    cancel(&mut app, "Sage");
    assert!(!app.shown("#mission-gallery-grid"));
    app.click("#mission-dock-chats");
    app.frames(25);
    assert_eq!(horizon_portrait_shift(&mut app, "#mission-recent-nav2"), Some(-100));
    app.keys("Escape");
    app.frames(20);

    app.host.set_state("horizon_sidebar_mode", "rail".into()).unwrap();
    app.click("#mission-card-nav1");
    app.frames(30);
    app.click("#horizon-obs-customize");
    cancel(&mut app, "Nova");
    menu(&mut app, "#horizon-obs-captain", "Open Navigator chat");
    cancel(&mut app, "Nova");
    assert!(app.shown("#horizon-observatory"), "cancel must not navigate away");
    app.click("#horizon-breadcrumb");
    app.frames(22);
    assert_eq!(horizon_portrait_shift(&mut app, "#horizon-recent-item-nav2"), Some(-100));
    app.keys("Escape");
    app.frames(20);
    app.double_click("#horizon-obs-captain");
    app.frames(30);
    for target in ["#horizon-open-observatory", "#horizon-back-observatory", "#constellation-nav-nav1"] {
        assert_eq!(horizon_portrait_shift(&mut app, target), Some(140), "{target}");
    }
    assert!(app.find("#horizon-chat-switcher >> \"Nova\"").is_some());
    app.click("#horizon-chat-switcher");
    app.frames(22);
    app.click("#horizon-switch-customize");
    cancel(&mut app, "Nova");

    // Edit a different Navigator without switching chats. An overflow entry uses flattened data.
    menu(&mut app, "#constellation-nav-nav2", "Open Observatory");
    cancel(&mut app, "Sage");
    assert_eq!(state_of(&app, "fixture_open_chat"), "nav1".into());
    for i in 4..=5 {
        now["chats"].as_array_mut().unwrap().push(serde_json::json!({
            "id": format!("nav{i}"), "kind": "navigator", "title": format!("Mission {i}"), "updated": 5 - i,
            "navigator_avatar": "navigator_agent_01_glacier_blue", "navigator_name": format!("Pilot {i}"),
            "navigator_accent_hue": 240
        }));
    }
    app.host.set_state("sessions", crate::plugins::json_value(&now)).unwrap();
    app.frames(20);
    app.click("#constellation-recent-chats");
    app.frames(20);
    assert_eq!(horizon_portrait_shift(&mut app, "#constellation-recent-nav2"), Some(-100));
    app.keys("Escape");
    app.frames(20);
    app.click("#constellation-nav-overflow");
    app.frames(20);
    assert_eq!(horizon_portrait_shift(&mut app, "#constellation-overflow-nav-nav5"), Some(20));
    assert_eq!(app.text("#constellation-overflow-nav-nav5"), "Pilot 5 · Mission 5");
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn cielon_horizon_sidebar_mode_and_dock_preference_persist_independently() {
    let root = scratch("horizon-sidebar");
    let t = root.join("templates");
    live::sync_zeron(&ui(), &t).unwrap();
    let fixture = compose(&t, "cielon-horizon").join("shell_fixture.luau");
    let storage = root.join("state");
    let mut app = mount_at(&fixture, &storage);
    assert!(app.host.run_command("shell.toggle_sidebar"));
    app.frames(30);
    app.click("#horizon-sidebar-mode-rail");
    app.frames(30);
    assert!(app.bounds("#horizon-constellation-rail").width > 50.);
    assert!(app.find("#mission-dock").is_some());
    app.click("#constellation-mission-control");
    app.frames(30);
    assert!(app.bounds("#horizon-constellation-rail").width < 1.);
    assert!(app.host.run_command("horizon.design"));
    app.frames(25);
    app.click("#mission-show-dock");
    app.click("#mission-apply");
    app.frames(25);
    assert!(app.find("#mission-dock").is_some(), "Mission Control always keeps its dock");
    app.host.save();
    drop(app);

    let mut app = mount_at(&fixture, &storage);
    assert!(app.host.run_command("shell.session_1"));
    app.frames(30);
    assert!(app.find("#horizon-regular-pill").is_some());
    assert!(app.bounds("#horizon-constellation-rail").width > 50.);
    assert!(app.find("#mission-dock").is_none());
    assert!(app.host.run_command("shell.toggle_sidebar"));
    app.frames(30);
    app.click("#horizon-sidebar-mode-hidden");
    app.frames(30);
    assert!(app.bounds("#horizon-constellation-rail").width < 1.);
    assert!(app.bounds("#shell-sidebar").width < 1.);
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn cielon_horizon_promotes_a_chat_without_retargeting_the_pending_draft() {
    let root = scratch("mission-promote");
    let t = root.join("templates");
    live::sync_zeron(&ui(), &t).unwrap();
    let mut app = mount_at(&compose(&t, "cielon-horizon").join("shell_fixture.luau"), &root.join("state"));
    assert!(app.host.run_command("horizon.mission_control"));
    app.frames(25);
    app.click("#mission-dock-chats");
    app.frames(25);
    app.click("#mission-recent-a1");
    app.frames(30);
    assert!(app.host.run_command("horizon.promote"));
    app.frames(35);
    assert!(app.find("#chat-home").is_some());
    assert_eq!(state_of(&app, "navigator_new_kind").to_json(), r#""navigator""#);
    let cargo = state_of(&app, "chat.composer.cargo").to_json();
    assert!(cargo.contains(r#""a1""#), "{cargo}");
    assert_horizon_dock_only(&mut app);
    app.click("#mission-dock-home");
    app.frames(25);
    app.click("#mission-dock-new");
    app.frames(25);
    assert!(app.find("#chat-home").is_some());
    assert_eq!(state_of(&app, "navigator_new_kind").to_json(), r#""navigator""#);
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn cielon_horizon_mission_control_filters_recent_conversations_in_streamer_mode() {
    let root = scratch("mission-streamer");
    let t = root.join("templates");
    live::sync_zeron(&ui(), &t).unwrap();
    let mut app = mount_at(&compose(&t, "cielon-horizon").join("shell_fixture.luau"), &root.join("state"));
    assert!(app.host.run_command("navigator_chats"));
    assert!(app.host.run_command("horizon.mission_control"));
    app.frames(35);
    app.click("#mission-dock-chats");
    app.frames(25);
    assert!(app.find("#mission-recent-nav1").is_some());
    assert!(app.find("#mission-recent-nav2").is_some());
    let allowed = zgx_script::Value::from_json(r#"{"nav1":true}"#).unwrap();
    app.host.set_state("screens/shell/streamer.luau::streamer_mode_allowed_chats", allowed).unwrap();
    app.host.set_state("screens/shell/streamer.luau::streamer_mode_active", true.into()).unwrap();
    app.frames(35);
    assert!(app.find("#mission-recent-nav1").is_some());
    assert!(app.find("#mission-recent-nav2").is_none());
    assert!(app.find("#mission-card-nav2").is_none());
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn cielon_horizon_opens_an_orbit_with_a_full_rail_at_startup() {
    let root = scratch("mission-startup");
    let t = root.join("templates");
    live::sync_zeron(&ui(), &t).unwrap();
    let fixture = compose(&t, "cielon-horizon").join("shell_fixture.luau");
    // Simulate a cached session feed that arrives before the shell is mounted.
    // The rail computes its overflow immediately when it has more than four entries.
    let source = std::fs::read_to_string(&fixture).unwrap();
    let start = r#"local shell = require("@app/screens/shell")"#;
    let cached = r#"
for n = 1, 16 do
    table.insert(model.chats, {
        id = "nav" .. n, kind = "navigator", title = "Mission " .. n,
        project = "atlas", device = "mac", status = "working", updated = NOW - n, created = NOW - HOUR,
    })
end
publish()
"#;
    assert!(source.contains(start));
    std::fs::write(&fixture, source.replace(start, &format!("{cached}{start}"))).unwrap();
    let mut app = mount_at(&fixture, &root.join("state"));
    assert!(app.host.run_command("horizon.all_navigators"));
    app.frames(30);
    app.click("#mission-gallery-nav16");
    app.frames(40);
    assert!(app.find("#horizon-obs-captain").is_some(), "{:?}", app.error());
    assert_eq!(state_of(&app, "fixture_open_chat").to_json(), r#""nav16""#);
}

#[test]
fn cielon_horizon_mission_control_browses_the_whole_fleet() {
    let root = scratch("mission-fleet");
    let t = root.join("templates");
    live::sync_zeron(&ui(), &t).unwrap();
    let mut app = mount_at(&compose(&t, "cielon-horizon").join("shell_fixture.luau"), &root.join("state"));
    let chats: Vec<_> = (0..16).map(|n| serde_json::json!({
        "id": format!("cap-{n}"), "title": format!("Mission {n}"), "kind": "navigator",
        "status": "done", "updated": 1_700_000_000 - n, "project": "proj-1"
    })).collect();
    let now = serde_json::json!({
        "projects": [{ "id": "proj-1", "name": "Cielon", "path": "/tmp/cielon", "device": "local", "created": 1_700_000_000 }],
        "chats": chats,
        "children": { "cap-0": [{ "id": "worker", "parent": "cap-0", "title": "Test approval", "status": "approval" }] },
        "archived": [], "devices": [], "places": { "pinned": [], "sections": [] }
    });
    app.host.set_state("sessions", zgx_script::Value::from_json(&now.to_string()).unwrap()).unwrap();
    assert!(app.host.run_command("horizon.mission_control"));
    app.frames(35);
    assert!(app.error().is_none(), "{:?}", app.error());
    assert!(app.find("#mission-review-worker").is_some());
    let x = app.bounds("#mission-card-cap-0").x;
    for _ in 0..7 {
        app.click("#mission-next");
        app.frames(3);
    }
    app.frames(40);
    assert!(near(app.bounds("#mission-card-cap-7").x, x));
    app.keys("ArrowLeft");
    app.frames(35);
    assert!(near(app.bounds("#mission-card-cap-6").x, x));
    app.host.set_state("motion_reduce", true.into()).unwrap();
    for _ in 0..7 {
        app.keys("ArrowLeft");
        app.frames(2);
    }
    assert!(near(app.bounds("#mission-card-cap-15").x, x));
    app.ui.scene.borrow_mut().resize(760., 660.);
    assert!(app.host.run_command("theme_light"));
    app.frames(20);
    assert!(app.find("#mission-card-cap-0").is_some());
    assert!(app.find("#mission-card-cap-1").is_none());
    app.click("#mission-card-cap-0");
    app.frames(40);
    assert!(app.find("#horizon-observatory").is_some());
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn cielon_horizon_constellation_rail_drawer_and_horizon_deck() {
    let root = scratch("horizon-shell");
    let t = root.join("templates");
    live::sync_zeron(&ui(), &t).unwrap();
    assert_eq!(official::verified(&t.join("cielon-horizon")), official::find("cielon-horizon"));
    let live = compose(&t, "cielon-horizon");
    let mut app = mount_at(&live.join("shell_fixture.luau"), &root.join("state"));
    app.frames(40);

    assert_eq!(state_of(&app, "horizon_sidebar_mode"), zgx_script::Value::from("hidden"));
    assert!(app.find("#chat-home").is_some());
    assert_horizon_dock_only(&mut app);

    app.click("#titlebar >> role:button \"Toggle sidebar\"");
    app.frames(40);
    assert!(app.bounds("#shell-sidebar").width > 200., "floating drawer opened");
    assert!(app.find("#horizon-pin-sidebar").is_some());
    for mode in ["hidden", "rail", "pinned"] {
        let button = app.bounds(&format!("#horizon-sidebar-mode-{mode}"));
        assert!(button.width > 50. && button.y + button.height <= H, "{mode} {button:?}");
    }
    app.click("#horizon-sidebar-mode-pinned");
    app.frames(40);
    assert!(app.bounds("#horizon-constellation-rail").width < 1.0, "rail hides while sidebar is pinned");
    assert!(app.bounds("#shell-sidebar").width > 200., "pinned sidebar docked");
    app.click("#horizon-unpin-sidebar");
    app.frames(40);
    assert_eq!(state_of(&app, "horizon_sidebar_mode"), zgx_script::Value::from("hidden"));
    assert!(app.bounds("#horizon-constellation-rail").width < 1.);
    assert!(app.host.run_command("shell.toggle_sidebar"));
    app.frames(40);
    app.click("#horizon-sidebar-mode-rail");
    app.frames(40);
    assert!(near(app.bounds("#horizon-constellation-rail").width, 54.));
    assert!(app.bounds("#shell-sidebar").width < 1.);

    // Regular solo chat shows quiet Bridge Pill and no Fleet Observatory.
    assert!(app.host.run_command("shell.session_1"));
    app.frames(40);
    assert!(app.find("#horizon-regular-pill").is_some(), "regular chat shows quiet bridge pill");
    assert!(app.find("#horizon-observatory").is_none(), "regular chat does not mount observatory");

    // Add Navigator sessions and open nav1 from the Constellation Rail.
    assert!(app.host.run_command("navigator_chats"));
    app.frames(40);
    assert!(app.find("#constellation-nav-nav1").is_some(), "captain portrait orb appears on rail");
    app.click("#constellation-nav-nav1");
    app.frames(40);

    // Navigator opens directly onto the Full-Page Live 3D Fleet Observatory + Editorial Breadcrumb,
    // and does NOT auto-open the right drawer.
    assert!(app.find("#horizon-observatory").is_some(), "navigator opens full-page 3D fleet observatory");
    assert!(app.find("#horizon-breadcrumb").is_some(), "observatory mounts editorial breadcrumb in titlebar");
    assert!(app.find("#horizon-obs-captain").is_some(), "3D captain beacon visible at center");
    assert!(app.find("#horizon-obs-composer").is_none(), "the orbit starts without a selection");
    app.click("#horizon-obs-captain");
    app.frames(12);
    let composer = app.bounds("#horizon-obs-composer");
    assert!(composer.y + composer.height <= app.bounds("#mission-dock").y);
    assert!(app.find("#horizon-open-mission").is_none(), "no redundant Mission button while on Observatory page");
    assert!(app.find("#horizon-open-observatory").is_none());
    assert!(app.bounds("#shell-files").width < 1.0, "right panel must not auto-open in Horizon");

    // Double-click the Navigator to open its full-height chat.
    app.double_click("#horizon-obs-captain");
    app.frames(30);
    assert!(app.find("#horizon-observatory").is_none(), "observatory unmounts when entering Captain chat");
    assert!(app.find("#horizon-back-observatory").is_some(), "chat shows <- Observatory pill in breadcrumb");
    assert!(app.find("#horizon-chat-switcher").is_some(), "chat shows Captain/worker switcher in breadcrumb");
    assert!(app.find("#horizon-open-mission").is_some(), "companion Mission toggle appears inside chat view");
    assert!(app.find("#horizon-open-observatory").is_some());

    // Click <- Observatory -> returns cleanly to the full-page 3D Observatory.
    app.click("#horizon-back-observatory");
    app.frames(30);
    assert!(app.find("#horizon-observatory").is_some(), "clicking back pill returns to 3D observatory");
    assert!(app.find("#horizon-obs-composer").is_none(), "returning clears the selection");
    assert!(app.find("#horizon-breadcrumb").is_some(), "observatory restores editorial breadcrumb");
    let hub = app.target("#horizon-instrument").unwrap();
    let reopened = app.ui.scene.borrow().shader_uniforms(hub);
    assert!(reopened.time > 0., "the instrument starts again after returning from chat");

    // Verify narrow width & Cielon White light theme produce zero errors.
    app.ui.scene.borrow_mut().resize(760., 640.);
    assert!(app.host.run_command("theme_light"));
    app.frames(30);
    assert!(app.ui.scene.borrow().shader_uniforms(hub).time > reopened.time);
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn cielon_horizon_observatory_selects_the_navigator_and_dismisses_before_leaving() {
    let (mut app, _) = horizon_navigators("horizon-select-navigator");
    app.click("#mission-card-nav1");
    app.frames(35);
    assert!(app.find("#horizon-obs-composer").is_none());
    assert_eq!(app.text("#horizon-obs-captain-label"), "Open Navigator chat →");
    app.click("#horizon-obs-captain");
    app.frames(12);
    assert!(app.shown("#horizon-obs-composer"));
    assert_eq!(app.text("#horizon-obs-target"), "Nova");
    assert_eq!(app.text("#horizon-obs-input"), "Describe the mission for Nova…");
    app.fill("#horizon-obs-input", "Start the first wave");
    app.click("#horizon-obs-composer-close");
    app.frames(5);
    assert!(app.find("#horizon-obs-composer").is_none());

    let commands = app.host.commands().get();
    let focus = commands.iter().find(|c| c.id == "shell.focus_composer").unwrap();
    assert_eq!(focus.key.as_deref(), Some("cmd+l"));
    assert!(app.host.run_command(&focus.id));
    app.frames(12);
    assert_eq!(app.text("#horizon-obs-target"), "Nova");
    assert_eq!(app.ui.input.focused(), Some(app.target("#horizon-obs-input").unwrap()));
    app.keys("Enter");
    app.frames(6);
    let sent: serde_json::Value = serde_json::from_str(&state_of(&app, "fixture_sent").to_json()).unwrap();
    assert_eq!(sent.as_array().unwrap().len(), 1);
    assert_eq!(sent[0]["session"], "nav1");
    assert_eq!(sent[0]["text"], "Start the first wave");
    app.keys("Escape");
    app.frames(5);
    assert!(app.find("#horizon-obs-composer").is_none());
    assert!(app.shown("#horizon-observatory"));
    app.keys("i");
    app.frames(12);
    assert_eq!(app.ui.input.focused(), Some(app.target("#horizon-obs-input").unwrap()));
    app.keys("Escape");
    app.frames(5);
    assert!(app.find("#horizon-obs-input").is_none());
    app.keys("Escape");
    app.frames(30);
    assert!(app.shown("#mission-control"));
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn cielon_horizon_observatory_opens_the_navigator_by_double_click_enter_or_empty_fleet_link() {
    let (mut app, _) = horizon_navigators("horizon-open-navigator");
    app.click("#mission-card-nav1");
    app.frames(35);
    for action in ["double-click", "keyboard", "link"] {
        assert!(app.find("#horizon-obs-composer").is_none(), "{action}");
        match action {
            "double-click" => app.double_click("#horizon-obs-captain"),
            "keyboard" => {
                let hub = app.target("#horizon-obs-captain").unwrap();
                assert!(app.ui.input.focus(&app.ui.scene, Some(hub)));
                app.keys("Space");
                app.frames(12);
                assert_eq!(app.text("#horizon-obs-target"), "Nova");
                app.keys("Enter");
            }
            _ => app.click("#horizon-obs-captain-label"),
        }
        app.frames(30);
        assert!(app.find("#horizon-observatory").is_none(), "{action}");
        assert_eq!(state_of(&app, "fixture_open_chat"), zgx_script::Value::from("nav1"));
        app.click("#horizon-back-observatory");
        app.frames(30);
    }
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn cielon_horizon_observatory_sends_to_the_selected_worker_and_keeps_drafts_separate() {
    let (mut app, mut now) = horizon_navigators("horizon-worker-message");
    now["children"]["nav1"] = serde_json::json!([{
        "id":"build","parent":"nav1","title":"Build checks","status":"working","harness":"codex"
    }]);
    app.host.set_state("sessions", crate::plugins::json_value(&now)).unwrap();
    app.click("#mission-card-nav1");
    app.frames(40);
    assert!(app.find("#horizon-obs-composer").is_none());
    app.click("#horizon-obs-captain");
    app.frames(12);
    app.fill("#horizon-obs-input", "Plan next wave");
    let worker = "#horizon-station-child-build";
    app.click(worker);
    app.frames(30);
    assert!(app.shown("#horizon-orbit-inspector"));
    assert_eq!(app.text("#horizon-obs-target"), "Build checks");
    assert_eq!(app.text("#horizon-obs-input"), "Message Build checks…");
    app.fill("#horizon-obs-input", "Check logs");
    app.click("#horizon-obs-captain");
    app.frames(12);
    assert!(app.find("#horizon-orbit-inspector").is_none());
    assert_eq!(app.text("#horizon-obs-target"), "Nova");
    assert_eq!(app.text("#horizon-obs-input"), "Plan next wave");
    app.click(worker);
    app.frames(30);
    assert!(app.host.run_command("shell.focus_composer"));
    app.frames(5);
    assert_eq!(app.ui.input.focused(), Some(app.target("#horizon-obs-input").unwrap()));
    app.keys("Enter");
    app.frames(6);
    let sent: serde_json::Value = serde_json::from_str(&state_of(&app, "fixture_sent").to_json()).unwrap();
    assert_eq!(sent.as_array().unwrap().len(), 1);
    assert_eq!(sent[0]["session"], "build");
    assert_eq!(sent[0]["text"], "Check logs");
    let hub = app.target("#horizon-instrument").unwrap();
    assert_eq!(app.ui.scene.borrow().shader_uniforms(hub).params[2][3], 0., "no Navigator pulse");
    app.keys("Escape");
    app.frames(6);
    assert!(app.find("#horizon-obs-composer").is_none());
    assert!(app.find("#horizon-orbit-inspector").is_none());
    app.double_click(worker);
    app.frames(30);
    assert!(app.find("#horizon-observatory").is_none());
    assert_eq!(state_of(&app, "fixture_open_chat"), zgx_script::Value::from("build"));
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn cielon_horizon_observatory_keeps_long_task_details_and_messages_in_bounds() {
    let (mut app, _) = horizon_navigators("horizon-long-tasks");
    app.click("#mission-card-nav1");
    app.frames(35);
    let title = "Resolve conflicting authentication settings in the desktop sign-in flow";
    let branch = "cielon/update-desktop-sign-in";
    let tasks = (0..14)
        .map(|i| serde_json::json!({
            "id": format!("task{i:02}"), "title": title, "role": "Implementer", "harness": "antigravity",
            "model": "Gemini Neon", "branch": branch, "workerChatId": format!("chat{i}"), "status": "landed",
            "diffAdded": 1203, "diffRemoved": 34
        }))
        .collect::<Vec<_>>();
    let session = serde_json::json!({
        "id": "nav1", "kind": "navigator", "state": "ready", "title": "Application Bug Review",
        "api_usage": { "total_usd": 68.21, "usd": 68.21, "tokens": 1200, "unpriced": 0, "turns": [] },
        "mission": { "wave": 2, "tasks": tasks }
    });
    let mut chats = serde_json::json!({
        "chat0": {
            "session": { "id": "chat0", "state": "ready" },
            "messages": [{
                "id": "reply", "role": "assistant",
                "text": "Fixed the sign-in flow across desktop and web. All integration tests now pass.",
                "tools": [{ "name": "Tool", "target": "Run update_steps", "status": "done" }]
            }]
        }
    });
    app.host.set_state("fixture.chats", crate::plugins::json_value(&chats)).unwrap();
    app.host.set_state("chat.session", crate::plugins::json_value(&session)).unwrap();
    app.frames(35);
    app.click("#horizon-station-task00");
    app.frames(35);
    assert_eq!(app.text("#horizon-landed-toggle"), "14 finished");
    assert!(text_box(&mut app, "#horizon-obs-mission-pill", "$68.21").is_some());
    let details = "#horizon-orbit-inspector";
    for part in [title, branch, "Landed", "+1203", "−34", "integration tests"] {
        assert!(text_box(&mut app, details, part).is_some(), "missing {part} in inspector");
    }
    assert!(text_box(&mut app, details, "update_steps").is_none(), "omit the last successful step");
    assert_eq!(app.text("#horizon-obs-target"), title);
    assert_eq!(app.text("#horizon-obs-input"), "Message…");
    for (w, h) in [(1728., 1084.), (980., 720.), (680., 560.), (480., 540.)] {
        app.ui.scene.borrow_mut().resize(w, h);
        app.frames(20);
        let input = app.bounds("#horizon-obs-input");
        let recipient = app.bounds("#horizon-obs-target");
        let send = app.bounds("#horizon-obs-send");
        let composer = app.bounds("#horizon-obs-composer");
        let gap = input.x - recipient.x - recipient.width;
        assert!((0.0..=12.0).contains(&gap), "input {input:?} after {recipient:?} at {w}");
        assert!(input.width > composer.width * 0.4, "input {input:?} in {composer:?} at {w}");
        assert!(input.x + input.width <= send.x);
        assert!(composer.y + composer.height <= app.bounds("#mission-dock").y);
        let history_button = app.bounds("#horizon-landed-toggle");
        assert!(history_button.x + history_button.width <= w, "finished tasks must stay reachable");
        let panel = app.bounds(details);
        let chart = app.bounds("#horizon-chart");
        assert!(panel.y >= chart.y && panel.y + panel.height <= chart.y + chart.height);
        assert!(panel.x >= chart.x + chart.width, "inspector {panel:?} overlaps chart {chart:?}");
    }
    chats["chat0"]["messages"][0]["tools"][0]["status"] = "failed".into();
    app.host.set_state("fixture.chats", crate::plugins::json_value(&chats)).unwrap();
    app.frames(15);
    assert!(text_box(&mut app, details, "update_steps").is_some(), "failures stay visible");
    app.hover("#horizon-station-task00");
    app.frames(20);
    assert!(app.find("#horizon-orbit-hover-card").is_none(), "the selected task already has an inspector");
    app.hover("#horizon-station-task02");
    app.frames(20);
    assert!(text_box(&mut app, "#horizon-orbit-hover-card", "Resolve").is_some(), "identify compact markers");
    app.click("#horizon-landed-toggle");
    app.frames(15);
    let history = app.bounds("#horizon-landed-popover");
    assert!(history.height > 0. && history.height < app.bounds("#horizon-observatory").height);
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn cielon_horizon_observatory_inspects_unavailable_chats_and_distinguishes_clicks_from_dragging() {
    let (mut app, _) = horizon_navigators("horizon-inspect-only");
    app.click("#mission-card-nav1");
    app.frames(35);
    let session = serde_json::json!({
        "id": "nav1", "kind": "navigator", "state": "ready", "mission": { "tasks": [
            { "id": "test", "title": "Run tests", "status": "running", "workerChatId": "tests" },
            { "id": "docs", "title": "Write docs", "status": "planned" }
        ] }
    });
    app.host.set_state("chat.session", crate::plugins::json_value(&session)).unwrap();
    app.frames(25);
    app.click("#horizon-station-docs");
    app.frames(25);
    assert!(app.shown("#horizon-orbit-inspector"));
    assert!(app.find("#horizon-obs-composer").is_none());
    app.keys("Escape");
    app.frames(5);
    assert!(app.find("#horizon-orbit-inspector").is_none());
    app.click("#horizon-station-test");
    app.frames(30);
    assert_eq!(app.text("#horizon-obs-target"), "Run tests");
    let chart = app.bounds("#horizon-chart");
    let (x, y) = (chart.x + 20., chart.y + 20.);
    zgx_script::driver::drag_between(&mut app.ui, (x, y), (x + 130., y));
    app.frames(25);
    assert!(app.shown("#horizon-obs-composer"), "a drag keeps the selection");
    let button = PointerButton::Primary;
    pointer(&mut app, InputEvent::PointerDown { x, y, button });
    pointer(&mut app, InputEvent::PointerUp { x, y, button });
    assert!(app.find("#horizon-obs-composer").is_none());
    assert!(app.find("#horizon-orbit-inspector").is_none());

    app.click("#horizon-station-test");
    app.frames(30);
    assert!(app.shown("#horizon-obs-composer"));
    let allowed = crate::plugins::json_value(&serde_json::json!({ "nav1": true }));
    app.host.set_state("screens/shell/streamer.luau::streamer_mode_allowed_chats", allowed).unwrap();
    app.host.set_state("screens/shell/streamer.luau::streamer_mode_active", true.into()).unwrap();
    app.frames(15);
    assert!(app.shown("#horizon-orbit-inspector"));
    assert!(app.find("#horizon-obs-composer").is_none());

    // Let the first click lay out the composer before the second press at
    // the same coordinates. Closing the inspector must not move the target away.
    let (x, y) = middle(app.bounds("#horizon-obs-captain"));
    app.ui.input.forget_clicks();
    for _ in 0..2 {
        pointer(&mut app, InputEvent::PointerDown { x, y, button });
        pointer(&mut app, InputEvent::PointerUp { x, y, button });
    }
    app.frames(30);
    assert!(app.find("#horizon-observatory").is_none());
    assert_eq!(state_of(&app, "fixture_open_chat"), zgx_script::Value::from("nav1"));
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn cielon_horizon_observatory_is_one_click_away_with_multiple_tabs() {
    let root = scratch("horizon-observatory-tabs");
    let t = root.join("templates");
    live::sync_zeron(&ui(), &t).unwrap();
    let mut app = mount_at(&compose(&t, "cielon-horizon").join("shell_fixture.luau"), &root.join("state"));
    assert!(app.host.run_command("navigator_chats"));
    app.click("#mission-dock-home");
    app.frames(30);
    app.click("#mission-card-nav1");
    app.frames(30);
    app.double_click("#horizon-obs-captain");
    app.frames(30);

    // A second tab with a saved split takes the breadcrumb's titlebar space.
    let tabs = serde_json::json!([
        {"kind": "row", "key": "b1", "children": [{"kind": "leaf", "id": "b1"}, {"kind": "leaf", "id": "b2"}]},
        {"kind": "leaf", "id": "nav1"}
    ]);
    app.host.set_state("inset_split_trees", crate::plugins::json_value(&tabs)).unwrap();
    app.frames(35);
    assert!(app.find("#session-tab-b1").is_some() && app.find("#session-tab-nav1").is_some());
    assert!(app.find("#horizon-back-observatory").is_none());
    let action = app.bounds("#titlebar-actions >> #horizon-open-observatory");
    let strip = app.bounds("#session-tabs-scroll");
    assert!(action.x >= strip.x + strip.width && action.width > 50.);
    app.click("#horizon-open-observatory");
    app.frames(30);
    assert!(app.find("#horizon-observatory").is_some());
    assert!(app.find("#horizon-open-observatory").is_none());
    assert!(app.find("#session-tab-b1").is_some(), "the other split stays open");
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn cielon_horizon_solid_chat_continues_the_window_background() {
    let root = scratch("horizon-paper");
    let t = root.join("templates");
    live::sync_zeron(&ui(), &t).unwrap();
    let mut app = mount_at(&compose(&t, "cielon-horizon").join("shell_fixture.luau"), &root.join("state"));
    assert!(app.host.run_command("shell.session_1"));
    for scheme in ["theme_light", "theme_dark"] {
        assert!(app.host.run_command(scheme));
        app.frames(40);
        let window = app.target("#shell").unwrap();
        let card = app.target("#shell-page-card").unwrap();
        let scene = app.ui.scene.borrow();
        let surface = |node| match scene.kind(node) {
            NodeKind::Panel { quad, .. } | NodeKind::Quad(quad) => quad,
            other => panic!("expected surface, got {other:?}"),
        };
        assert_eq!(surface(window).fill, surface(card).fill, "{scheme} margin");
        assert!(surface(card).radius > 0., "chat uses the inset radius");
    }
}

#[test]
fn cielon_horizon_instrument_opens_and_animates_only_with_motion() {
    let root = scratch("horizon-motion");
    let t = root.join("templates");
    live::sync_zeron(&ui(), &t).unwrap();
    let mut app = mount_at(&compose(&t, "cielon-horizon").join("shell_fixture.luau"), &root.join("state"));
    assert!(app.host.run_command("navigator_chats"));
    app.click("#mission-dock-home");
    app.frames(25);
    app.click("#mission-card-nav1");
    app.frames(10);
    let hub = app.target("#horizon-instrument").unwrap();
    let chart = app.target("#horizon-chart").unwrap();
    let links = app.target("#horizon-links").unwrap();
    let start = app.ui.scene.borrow().shader_uniforms(hub);
    assert!((0.0..1.0).contains(&start.params[2][2]), "opening sweep");
    assert_eq!(start.params[2][1], 0., "a healthy fleet has no alert tint");
    assert!(app.find("#horizon-obs-input").is_none());
    app.click("#horizon-obs-captain");
    assert!(app.find("#horizon-obs-input").is_some(), "can select the Navigator during launch");
    app.frames(80);
    let opened = app.ui.scene.borrow().shader_uniforms(hub);
    assert!(opened.time > start.time, "the orbital clock must advance");
    assert_eq!(opened.params[2][2], 1.);
    assert_eq!(app.ui.scene.borrow().shader_uniforms(links).time, 0., "empty fleet stays still");
    let sent = |app: &TestApp| serde_json::from_str::<serde_json::Value>(&state_of(app, "fixture_sent").to_json()).unwrap();
    app.fill("#horizon-obs-input", "Run the tests");
    app.click("#horizon-obs-mission-pill");
    assert_eq!(sent(&app), serde_json::json!([]), "leaving the field keeps the draft");
    app.click("#horizon-obs-send");
    app.frames(8);
    assert_eq!(sent(&app)[0]["session"], "nav1");
    assert_eq!(sent(&app)[0]["text"], "Run the tests");
    let pulse = app.ui.scene.borrow().shader_uniforms(hub).params[2][3];
    assert!(pulse > 0. && pulse < 1., "sending a command launches a pulse");
    app.host.set_state("motion_reduce", true.into()).unwrap();
    app.frames(5);
    let still = app.ui.scene.borrow().shader_uniforms(hub);
    app.frames(90);
    let after = app.ui.scene.borrow().shader_uniforms(hub);
    assert_eq!(still.time, after.time);
    assert_eq!(still.params, after.params, "no pulse continues after motion is reduced");
    assert_eq!(app.ui.scene.borrow().shader_uniforms(chart).params[0][3], 0.);
    app.fill("#horizon-obs-input", "Check the results");
    app.keys("Enter");
    app.frames(8);
    assert_eq!(sent(&app)[1]["session"], "nav1");
    assert_eq!(sent(&app)[1]["text"], "Check the results");
    assert_eq!(app.ui.scene.borrow().shader_uniforms(hub).params[2][3], 0.);
    app.host.set_state("motion_reduce", false.into()).unwrap();
    app.frames(12);
    let resumed = app.ui.scene.borrow().shader_uniforms(hub);
    assert!(resumed.time > still.time, "motion resumes");
    assert_eq!(resumed.params[2][2], 1., "resuming skips the opening sweep");
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn cielon_horizon_orbiting_stations_overlap_free_and_worker_split() {
    let root = scratch("horizon-stations");
    let t = root.join("templates");
    live::sync_zeron(&ui(), &t).unwrap();
    let live = compose(&t, "cielon-horizon");
    let mut app = mount_at(&live.join("shell_fixture.luau"), &root.join("state"));
    assert!(app.host.run_command("navigator_chats"));
    app.click("#mission-dock-home");
    app.frames(30);
    app.click("#mission-card-nav1");
    app.frames(30);

    // Inject an 8-task live mission (5 live/planned + 3 landed) with a live worker approval.
    let session_json = serde_json::json!({
        "id": "nav1",
        "state": "ready",
        "title": "Refactor auth",
        "kind": "navigator",
        "access": "auto-accept-edits",
        "navigator": { "crewPresetId": "cross-review", "avatar": "navigator_agent_01_glacier_blue" },
        "api_usage": { "total_usd": 0.24, "usd": 0.24, "tokens": 1200, "unpriced": 0, "turns": [] },
        "mission": {
            "goal": "Refactor OAuth middleware, token refresh, and integration tests cleanly across isolated worktrees.",
            "wave": 2,
            "status": "active",
            "tasks": [
                { "id": "t1", "title": "API gateway", "role": "implementer", "harness": "codex", "status": "running", "workerChatId": "a1", "diffAdded": 84, "diffRemoved": 12 },
                { "id": "t2", "title": "Auth tokens", "role": "implementer", "harness": "claude-code", "status": "running", "workerChatId": "a2", "diffAdded": 142, "diffRemoved": 38 },
                { "id": "t3", "title": "Code scout", "role": "scout", "harness": "antigravity", "status": "reviewing", "isolation": "worktree", "workerChatId": "a3" },
                { "id": "t4", "title": "Session store", "role": "implementer", "harness": "claude-code", "status": "planned" },
                { "id": "t5", "title": "Rate limits", "role": "implementer", "harness": "codex", "status": "planned" },
                { "id": "t6", "title": "Audit logs", "role": "reviewer", "harness": "claude-code", "status": "landed" },
                { "id": "t7", "title": "CLI flags", "role": "implementer", "harness": "codex", "status": "landed" },
                { "id": "t8", "title": "Docs pass", "role": "implementer", "harness": "antigravity", "status": "landed" }
            ]
        }
    });
    let asks_json = serde_json::json!({ "a1": "approval" });
    let details_json = serde_json::json!({
        "a1": { "kind": "approval", "request": "req-1", "command": "cargo test --workspace" }
    });
    app.host.set_state("chat.session", zgx_script::Value::from_json(&session_json.to_string()).unwrap()).unwrap();
    app.host.set_state("chat.asks", zgx_script::Value::from_json(&asks_json.to_string()).unwrap()).unwrap();
    app.host.set_state("chat.ask_details", zgx_script::Value::from_json(&details_json.to_string()).unwrap()).unwrap();
    app.frames(40);

    assert!(app.find("#horizon-observatory").is_some(), "full-page 3D observatory must mount");
    assert!(app.find("#horizon-breadcrumb").is_some(), "editorial breadcrumb must mount in titlebar");
    assert!(app.find("#horizon-obs-captain").is_some(), "center 3D captain beacon must mount");
    assert!(app.find("#horizon-alert-bar").is_some(), "live worker approval surfaces top observatory badge");
    assert!(app.find("#horizon-landed-toggle").is_some(), "landed tasks summarize behind pill");
    assert!(app.find("#horizon-overflow-toggle").is_some(), "5th live task rolls cleanly into +1 more orbiting pill");
    assert!(app.find("#horizon-station-land-t3").is_some(), "reviewing worktree task exposes 1-click Land chip");
    let instrument = app.target("#horizon-instrument").unwrap();
    let links = app.target("#horizon-links").unwrap();
    assert_eq!(app.ui.scene.borrow().shader_uniforms(instrument).params[2][1], 1., "approval tint");
    let routes = app.ui.scene.borrow().shader_uniforms(links);
    assert!(routes.time > 0., "live traffic");
    assert_eq!(routes.params[2], [3., 2., 1., 4.], "approval, review, running, planned");
    assert!(app.host.run_command("theme_light"));
    app.frames(30);
    assert_eq!(app.ui.scene.borrow().shader_uniforms(instrument).params[2][1], 1., "theme keeps approval tint");
    assert_eq!(app.ui.scene.borrow().shader_uniforms(links).params[2], routes.params[2]);

    // Top 4 priority live tasks (t1 approval, t3 landable, t2 working, t4 planned) sit on the 4 main filaments;
    // t5 has a secondary orbit slot and is also accessible in the list.
    for tid in ["t1", "t2", "t3", "t4"] {
        assert!(app.find(&format!("#horizon-station-{tid}")).is_some(), "pinned filament card {tid} must be mounted");
    }
    assert!(app.find("#horizon-orbit-extra-t5").is_some());
    for tid in ["t6", "t7", "t8"] {
        assert!(app.find(&format!("#horizon-station-{tid}")).is_none(), "landed task {tid} stays in landed popover");
    }

    // Verify full-height Observatory bounds and zero card-vs-Captain or card-vs-card overlaps across widths.
    for width in [1240., 960., 780.] {
        app.ui.scene.borrow_mut().resize(width, 820.);
        app.frames(25);
        let obs = app.bounds("#horizon-observatory");
        assert!(obs.height > 700., "at {width}px: observatory must occupy full window height, got {obs:?}");

        let cap = app.bounds("#horizon-obs-captain");
        assert!(near(cap.width, cap.height), "the dial stays round: {cap:?}");
        assert!(near(middle(cap).0, middle(obs).0), "the dial stays centered");
        let paths = app.ui.scene.borrow().shader_uniforms(links).params;
        for (i, tid) in ["t1", "t3", "t2", "t4"].iter().enumerate() {
            let card = app.bounds(&format!("#horizon-station-{tid}"));
            let edge = if i < 2 { card.x + card.width } else { card.x };
            assert!(near(paths[0][i], (middle(cap).0 - edge).abs()), "path to {tid} at {width}px");
            assert!(near(paths[1][i], middle(card).1 - middle(cap).1), "height of {tid} at {width}px");
        }
        let cards = ["t1", "t2", "t3", "t4"]
            .into_iter()
            .map(|tid| (tid, app.bounds(&format!("#horizon-station-{tid}"))))
            .collect::<Vec<_>>();
        for (tid, r) in &cards {
            let cap_overlap = r.x < cap.x + cap.width - 1.
                && cap.x < r.x + r.width - 1.
                && r.y < cap.y + cap.height - 1.
                && cap.y < r.y + r.height - 1.;
            assert!(!cap_overlap, "at {width}px: worker card {tid} ({r:?}) overlapped Captain ({cap:?})");
            assert!(
                r.x >= obs.x - 1. && r.x + r.width <= obs.x + obs.width + 1.,
                "at {width}px: worker card {tid} ({r:?}) bled outside observatory ({obs:?})"
            );
        }
        for i in 0..cards.len() {
            for j in (i + 1)..cards.len() {
                let (a_name, a) = cards[i];
                let (b_name, b) = cards[j];
                let overlap = a.x < b.x + b.width - 1.
                    && b.x < a.x + a.width - 1.
                    && a.y < b.y + b.height - 1.
                    && b.y < a.y + a.height - 1.;
                assert!(!overlap, "at {width}px: card {a_name} ({a:?}) overlapped {b_name} ({b:?})");
            }
        }
    }

    // Restore desktop width: test approval popover, landed popover, and overflow popover.
    app.ui.scene.borrow_mut().resize(1240., 820.);
    app.frames(25);
    let captain = middle(app.bounds("#horizon-obs-captain"));
    let before = middle(app.bounds("#horizon-station-t1"));
    app.click("#horizon-orbit-right");
    app.frames(40);
    let after = middle(app.bounds("#horizon-station-t1"));
    assert!((before.0 - after.0).abs() + (before.1 - after.1).abs() > 60.);
    assert_eq!(captain, middle(app.bounds("#horizon-obs-captain")));
    app.click("#horizon-orbit-left");
    app.frames(40);
    app.click("#horizon-alert-bar");
    app.frames(20);
    assert!(app.find("#horizon-alert-popover").is_some(), "clicking approval badge opens full command peek popover");

    app.click("#horizon-landed-toggle");
    app.frames(20);
    assert!(app.find("#horizon-landed-popover").is_some(), "clicking landed pill opens completed tasks popover");

    app.click("#horizon-overflow-toggle");
    app.frames(20);
    assert!(app.find("#horizon-overflow-popover").is_some(), "clicking +N more opens overflow workers popover");

    // Inspect a worker before opening its full-height chat.
    app.click("#horizon-station-t1");
    app.frames(20);
    assert!(app.find("#horizon-orbit-inspector").is_some(), "first click inspects the worker");
    app.click("#horizon-orbit-open");
    app.frames(35);
    assert!(app.find("#horizon-observatory").is_none(), "entering worker chat closes observatory");
    assert!(app.find("#horizon-back-observatory").is_some(), "worker chat mounts <- Observatory breadcrumb");
    assert!(app.find("#horizon-chat-switcher").is_some(), "worker chat mounts sibling switcher");
    assert!(app.find("#horizon-split-captain").is_some(), "worker chat offers Split with Captain button");

    // Sibling switcher popover hops cleanly between workers and Captain.
    app.click("#horizon-chat-switcher");
    app.frames(20);
    assert!(app.find("#horizon-fleet-switcher-popover").is_some(), "switcher opens Captain + worker jump menu");
    app.click("#horizon-switch-t2");
    app.frames(30);
    assert!(app.find("#horizon-observatory").is_none(), "hopping to sibling worker keeps full-height chat");
    app.click("#horizon-open-observatory");
    app.frames(35);
    assert!(app.find("#horizon-observatory").is_some());
    assert!(app.host.run_command("horizon.toggle_deck"));
    app.frames(35);
    assert_eq!(state_of(&app, "fixture_open_chat"), zgx_script::Value::from("a2"));

    // Companion Mission panel opens slim (~310px) inside chat, and auto-closes when returning to Observatory.
    app.click("#horizon-open-mission");
    app.frames(35);
    let mission_w = app.bounds("#shell-files").width;
    assert!(
        mission_w > 200. && mission_w <= 330.,
        "Mission Control must open as a compact slim panel (~310px), got {mission_w}"
    );

    // Split with Captain from worker chat -> shows Solo Captain control.
    app.click("#horizon-split-captain");
    app.frames(35);
    assert!(app.find("#horizon-solo-captain").is_some(), "solo captain control appears in split view");
    assert!(app.find("#mission-dock").is_none() && !app.shown("#shell-page-card"));
    let pane = app.bounds("#shell-page");
    assert!(near(pane.y + pane.height, app.bounds("#shell").height - 5.), "no reserved dock space in a split: {pane:?}");
    app.click("#horizon-open-observatory");
    app.frames(35);
    assert!(app.find("#horizon-observatory").is_some(), "the split returns to its Navigator");
    assert!(app.bounds("#shell-files").width < 1.);
    assert!(app.host.run_command("horizon.toggle_deck"));
    app.frames(35);
    app.click("#horizon-split-captain");
    app.frames(35);
    app.click("#horizon-solo-captain");
    app.frames(35);
    assert!(app.find("#horizon-solo-captain").is_none(), "returned to solo Captain chat");

    // Toggle Observatory via keyboard shortcut (cmd+shift+d) -> returns to Observatory & closes redundant Mission drawer.
    assert!(app.host.run_command("horizon.toggle_deck"));
    app.frames(40);
    assert!(app.find("#horizon-observatory").is_some(), "horizon.toggle_deck opens Observatory");
    assert!(app.bounds("#shell-files").width < 1., "returning to Observatory auto-hides redundant Mission panel");
    assert!(app.host.run_command("horizon.toggle_deck"));
    app.frames(35);
    assert!(app.find("#horizon-observatory").is_none(), "horizon.toggle_deck toggles back to last active chat");
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn cielon_horizon_constellation_rail_caps_idle_navigators_with_overflow_pill() {
    let root = scratch("horizon-rail-cap");
    let t = root.join("templates");
    live::sync_zeron(&ui(), &t).unwrap();
    let live = compose(&t, "cielon-horizon");
    let mut app = mount_at(&live.join("shell_fixture.luau"), &root.join("state"));
    assert!(app.host.run_command("navigator_chats"));
    app.frames(25);

    app.host.set_state("horizon_sidebar_mode", "rail".into()).unwrap();
    // Inject 7 Navigators: 1 actively working + 6 idle/done -> rail caps to 4 and shows +3 pill.
    let avatars = [
        "navigator_agent_01_glacier_blue",
        "navigator_agent_02_golden_amber",
        "navigator_agent_03_lime_mint",
        "navigator_agent_04_cyberpunk_violet",
        "navigator_agent_05_sakura_pink",
        "navigator_agent_06_coral_sunset",
        "navigator_agent_07_volcanic_ruby",
    ];
    let mut chats = Vec::new();
    for (idx, avatar) in avatars.iter().enumerate() {
        let i = idx + 1;
        let status = if i == 1 { "working" } else { "done" };
        chats.push(serde_json::json!({
            "id": format!("nav-cap-{i}"),
            "title": format!("Navigator Mission {i}"),
            "kind": "navigator",
            "status": status,
            "updated": 1_700_000_000 + (10 - i),
            "navigator_avatar": avatar
        }));
    }
    chats.push(serde_json::json!({
        "id": "proj-chat-1",
        "title": "Fix login flow",
        "project": "proj-1",
        "branch": "main",
        "status": "done",
        "updated": 1_700_000_050
    }));
    let now = serde_json::json!({
        "projects": [{ "id": "proj-1", "name": "zeron", "path": "/tmp/zeron", "device": "local", "created": 1_700_000_000 }],
        "chats": chats,
        "children": {},
        "archived": [],
        "devices": [],
        "places": { "pinned": [], "sections": [] }
    });
    app.host
        .set_state("sessions", zgx_script::Value::from_json(&now.to_string()).unwrap())
        .unwrap();
    app.frames(30);

    let visible_count = (1..=7)
        .filter(|i| app.find(&format!("#constellation-nav-nav-cap-{i}")).is_some())
        .count();
    assert_eq!(visible_count, 4, "rail should cap idle Navigators to 4 visible orbs");
    assert!(app.find("#constellation-nav-nav-cap-1").is_some(), "active working Navigator must stay visible");
    assert!(app.find("#constellation-nav-overflow").is_some(), "overflow pill must appear for hidden Navigators");

    // Clicking the +3 overflow pill opens the quick Navigator switcher popover.
    app.click("#constellation-nav-overflow");
    app.frames(30);
    assert!(app.find("#constellation-nav-popover").is_some(), "clicking +N opens quick navigator switcher popover");
    assert!(app.find("#constellation-overflow-nav-nav-cap-5").is_some(), "overflow navigator listed in popover");

    // Clicking a project orb opens the quick Project switcher popover with recent chats.
    app.click("#constellation-proj-proj-1");
    app.frames(30);
    assert!(app.find("#constellation-proj-popover-proj-1").is_some(), "clicking project orb opens quick project switcher popover");
    assert!(app.find("#constellation-proj-chat-proj-chat-1").is_some(), "project recent chat listed in popover");

    // Clicking "Open full sidebar" in the project popover opens the full Sidebar drawer.
    app.click("#constellation-proj-sidebar-proj-1");
    app.frames(35);
    assert!(app.bounds("#shell-sidebar").width > 200., "clicking sidebar action in popover opens full sidebar drawer");
    assert!(app.error().is_none(), "{:?}", app.error());
}

fn assert_checked(app: &mut TestApp, selector: &str, expected: bool) {
    let id = app.target(selector).unwrap();
    assert_eq!(app.ui.semantics.borrow().get(id).unwrap().checked, Some(expected), "{selector}");
}

fn settings_query(app: &mut TestApp, query: &str) {
    app.fill("#settings-search >> role:textbox", query);
    app.frames(10);
}

#[test]
fn cielon_horizon_appearance_controls_share_live_preferences_with_design_mode() {
    let root = scratch("horizon-appearance");
    let t = root.join("templates");
    live::sync_zeron(&ui(), &t).unwrap();
    let fixture = compose(&t, "cielon-horizon").join("shell_fixture.luau");
    let storage = root.join("state");
    let mut app = mount_at(&fixture, &storage);
    // A dock saved before Navigators were introduced still starts with their shortcut enabled.
    let legacy = zgx_script::Value::from_json(r#"{"projects":true,"chats":true,"settings":true}"#).unwrap();
    app.host.set_state("mission_dock_shortcuts", legacy).unwrap();
    app.ui.scene.borrow_mut().resize(W, 1450.);
    open_appearance(&mut app);
    for removed in ["#liquid-preview", "#setting-glass", "#setting-liquid_preset", "#settings-page >> \"Frosted glass\""] {
        assert!(app.find(removed).is_none(), "{removed}");
    }
    assert!(app.shown("#settings-page >> role:group \"Horizon\""));
    assert!(app.shown("role:group \"Motion\" >> #setting-reduce_motion"));
    assert!(app.shown("role:group \"Motion\" >> #settings-horizon-motion-style"));

    let sidebar = "#settings-horizon-sidebar-mode";
    assert_checked(&mut app, &format!("{sidebar} >> role:radio[1]"), true);
    app.click(&format!("{sidebar} >> \"Rail\""));
    app.frames(20);
    assert_eq!(state_of(&app, "horizon_sidebar_mode"), "rail".into());
    assert_checked(&mut app, &format!("{sidebar} >> role:radio[2]"), true);
    app.host.set_state("shell_collapsed", true.into()).unwrap();
    app.frames(25);
    app.click(&format!("{sidebar} >> \"Pinned\""));
    app.frames(25);
    assert_eq!(state_of(&app, "horizon_sidebar_mode"), "pinned".into());
    assert_eq!(state_of(&app, "shell_collapsed"), false.into());
    assert_checked(&mut app, &format!("{sidebar} >> role:radio[3]"), true);

    for key in ["in-chats", "wave", "navigators", "chats", "settings"] {
        let switch = format!("#settings-horizon-dock-{key} >> role:switch");
        assert_checked(&mut app, &switch, true);
        app.click(&switch);
        app.frames(5);
        assert_checked(&mut app, &switch, false);
        match key {
            "in-chats" => assert_eq!(state_of(&app, "mission_dock_in_chats"), false.into()),
            "wave" => assert_eq!(state_of(&app, "mission_dock_wave"), false.into()),
            _ => assert_eq!(state_of(&app, "mission_dock_shortcuts").field(key), Some(&false.into())),
        }
    }
    app.click("#settings-horizon-ambient-glow >> role:slider");
    app.frames(5);
    assert_eq!(state_of(&app, "mission_sky"), 50.0.into());
    assert!(app.shown("#settings-horizon-ambient-glow >> \"50%\""));
    app.keys("ArrowRight");
    app.frames(5);
    assert_eq!(state_of(&app, "mission_sky"), 55.0.into());
    app.keys("ArrowLeft");
    app.click("#settings-horizon-motion-style >> \"Expressive\"");
    app.frames(20);
    assert_eq!(state_of(&app, "horizon_motion_style"), "expressive".into());
    assert_checked(&mut app, "#settings-horizon-motion-style >> role:radio[3]", true);
    assert!(app.shown("#setting-horizon_motion_style >> ~\"livelier portraits\""));
    app.click("#setting-reduce_motion >> role:switch");
    app.frames(10);
    assert!(app.shown("#setting-horizon_motion_style >> ~\"Reduce motion is on\""));
    app.click("#setting-reduce_motion >> role:switch");
    app.frames(10);
    assert_eq!(state_of(&app, "horizon_motion_style"), "expressive".into());

    assert!(app.host.run_command("shell.session_1"));
    app.frames(30);
    assert!(!app.shown("#mission-dock"));
    assert!(app.bounds("#shell-sidebar").width > 180.);
    assert!(app.host.run_command("horizon.mission_control"));
    app.frames(30);
    assert!(app.shown("#mission-dock-new"));
    assert_eq!(app.opacity("#mission-sky"), 0.5);
    for key in ["navigators", "chats", "settings"] {
        assert!(!app.shown(&format!("#mission-dock-{key}")));
    }
    assert_eq!(app.error(), None);
    app.host.save();
    drop(app);

    let mut app = mount_at(&fixture, &storage);
    assert!(app.host.run_command("horizon.design"));
    app.frames(25);
    assert_eq!(state_of(&app, "horizon_sidebar_mode"), "pinned".into());
    assert_eq!(app.opacity("#mission-sky"), 0.5);
    assert_checked(&mut app, "#mission-motion >> role:radio[3]", true);
    for key in ["dock", "wave", "navigators", "chats", "settings"] {
        assert_checked(&mut app, &format!("#mission-show-{key}"), false);
    }
    app.click("#mission-show-chats");
    app.click("#mission-motion >> \"Minimal\"");
    app.click("#mission-apply");
    app.frames(25);
    assert!(app.shown("#mission-dock-chats"));
    open_appearance(&mut app);
    assert_checked(&mut app, "#settings-horizon-dock-chats >> role:switch", true);
    assert_checked(&mut app, "#settings-horizon-motion-style >> role:radio[1]", true);
    assert_eq!(app.error(), None);
}

#[test]
fn cielon_horizon_appearance_search_opens_the_visible_rows() {
    let root = scratch("horizon-settings-search");
    let t = root.join("templates");
    live::sync_zeron(&ui(), &t).unwrap();
    let mut app = mount_at(&compose(&t, "cielon-horizon").join("shell_fixture.luau"), &root.join("state"));
    assert!(app.host.run_command("shell.settings"));
    app.frames(25);
    for (query, title, key) in [
        ("Accent color throughout", "Accent color throughout", "accented"),
        ("Sidebar mode", "Sidebar mode", "horizon_sidebar_mode"),
        ("Show floating dock", "Show floating dock in chats", "horizon_dock_in_chats"),
        ("Wave magnification", "Wave magnification", "horizon_dock_wave"),
        ("Dock Navigators", "Navigators", "horizon_dock_navigators"),
        ("Dock Conversations", "Conversations", "horizon_dock_chats"),
        ("Dock Settings", "Settings", "horizon_dock_settings"),
        ("Ambient glow", "Ambient sky glow", "horizon_ambient_glow"),
        ("Motion style", "Motion style", "horizon_motion_style"),
    ] {
        settings_query(&mut app, query);
        app.click(&format!("#settings-search-results >> role:option \"{title}\""));
        app.frames(12);
        assert_eq!(state_of(&app, "shell_route_path"), "/settings/appearance".into());
        assert_eq!(state_of(&app, "settings_search_lit"), key.into());
        assert!(app.shown(&format!("#setting-{key}")), "{key}");
    }
    for query in ["Cielon Liquid", "Glass preset", "Frosted glass"] {
        settings_query(&mut app, query);
        assert!(app.shown("#settings-search-results >> \"No settings match.\""), "{query}");
    }
    app.host.set_state("settings_language", "zh-Hans".into()).unwrap();
    app.frames(20);
    settings_query(&mut app, "动效风格");
    assert!(app.shown("#settings-search-results >> role:option \"动效风格\""));
    assert!(app.shown("#settings-horizon-sidebar-mode >> \"固定\""));
    assert!(app.shown("#settings-horizon-motion-style >> \"均衡\""));
    assert!(app.host.run_command("horizon.design"));
    app.frames(25);
    assert!(app.shown("#mission-motion >> \"均衡\""));
    assert!(app.shown("#mission-apply >> \"应用\""));
    assert_eq!(app.error(), None);
}

#[test]
fn cielon_horizon_settings_activity_follows_sidebar_mode_and_template() {
    let root = scratch("horizon-settings-activity");
    let t = root.join("templates");
    live::sync_zeron(&ui(), &t).unwrap();
    let mut app = mount_at(&compose(&t, "cielon-horizon").join("shell_fixture.luau"), &root.join("state"));
    assert!(app.host.run_command("shell.settings"));
    app.frames(25);
    assert!(app.shown("#settings-general-behavior-tab"));
    assert_eq!(state_of(&app, "horizon_sidebar_mode"), "hidden".into());
    let check_activity = |app: &mut TestApp, visible: bool| {
        for key in ["activity", "view", "working", "archive_after"] {
            assert_eq!(app.shown(&format!("#settings-general-behavior-tab >> #setting-{key}")), visible, "{key}");
        }
        assert!(app.find("#setting-sleep").is_none());
        assert!(!app.shown("#settings-general-behavior-tab >> \"Sleep\""));
        assert_eq!(app.shown("#settings-search-results >> role:option \"Activity sidebar\""), visible);
    };
    // Keep a live query open while the sidebar is changed from outside Settings.
    settings_query(&mut app, "Activity sidebar");
    check_activity(&mut app, false);
    for mode in ["pinned", "rail", "hidden"] {
        app.host.set_state("horizon_sidebar_mode", mode.into()).unwrap();
        app.frames(25);
        check_activity(&mut app, mode != "hidden");
    }
    assert_eq!(app.error(), None);

    app.host.reload().unwrap();
    app.frames(30);
    assert!(app.host.run_command("shell.settings"));
    app.frames(25);
    settings_query(&mut app, "Activity sidebar");
    check_activity(&mut app, false);
    // Switching templates in the same window must also restore the default Activity controls.
    compose(&t, live::BUILTIN);
    app.host.reload().unwrap();
    app.frames(30);
    assert!(app.host.run_command("shell.settings"));
    app.frames(25);
    settings_query(&mut app, "Activity sidebar");
    check_activity(&mut app, true);
    settings_query(&mut app, "Sleep");
    assert!(!app.shown("#settings-search-results >> role:option \"Sleep\""));
    settings_query(&mut app, "");
    open_appearance(&mut app);
    assert!(app.shown("#setting-glass"));
    assert!(!app.shown("#settings-horizon-motion-style"));
    assert!(!app.shown("#liquid-preview"));
    assert_eq!(app.error(), None);
}

#[test]
fn cielon_liquid_appearance_keeps_frosted_glass_and_liquid_controls() {
    let root = scratch("liquid-appearance");
    let t = root.join("templates");
    live::sync_zeron(&ui(), &t).unwrap();
    let mut app = mount_at(&compose(&t, "cielon-liquid").join("shell_fixture.luau"), &root.join("state"));
    open_appearance(&mut app);
    assert!(app.shown("#setting-glass >> role:switch \"Frosted glass\""));
    assert!(app.shown("#settings-page >> role:group \"Cielon Liquid\""));
    assert!(app.shown("#liquid-preview"));
    assert!(app.shown("#setting-liquid_preset"));
    assert!(!app.shown("#settings-horizon-sidebar-mode"));
    assert!(!app.shown("#settings-horizon-motion-style"));
    app.click("#setting-glass >> role:switch");
    app.frames(20);
    assert_eq!(state_of(&app, "frosted"), false.into());
    assert!(!app.shown("#liquid-preview"));
    app.click("#setting-glass >> role:switch");
    app.frames(20);
    assert!(app.shown("#liquid-preview"));
    for title in ["Frosted glass", "Glass preset", "Accent color throughout"] {
        settings_query(&mut app, title);
        assert!(app.shown(&format!("#settings-search-results >> role:option \"{title}\"")), "{title}");
    }
    assert_eq!(app.error(), None);
}

#[test]
fn cielon_horizon_settings_shows_nav_and_toggles_cleanly() {
    let root = scratch("horizon-settings");
    let t = root.join("templates");
    live::sync_zeron(&ui(), &t).unwrap();
    let live = compose(&t, "cielon-horizon");
    let mut app = mount_at(&live.join("shell_fixture.luau"), &root.join("state"));
    app.frames(35);

    // Settings still has its own navigation when the workspace sidebar is hidden.
    app.click("#mission-dock-settings");
    app.frames(40);
    assert!(app.find("#shell-settings").is_some(), "settings view must mount");
    let nav = app.bounds("#settings-nav");
    assert!(
        nav.width > 180.,
        "settings navigation sidebar must open at full width even when Constellation Rail is unpinned: {nav:?}"
    );

    // Navigate across settings pages cleanly.
    app.click("#settings-nav >> \"Appearance\"");
    app.frames(35);
    assert!(app.find("#settings-page").is_some());
    app.click("#settings-nav >> \"Navigator\"");
    app.frames(35);
    assert!(app.find("#settings-page").is_some());

    // Toggling the sidebar command while in Settings collapses and restores #settings-nav.
    assert!(app.host.run_command("shell.toggle_sidebar"));
    app.frames(40);
    assert!(
        app.bounds("#settings-nav").width < 1.,
        "toggling sidebar in settings should collapse #settings-nav"
    );
    assert!(app.host.run_command("shell.toggle_sidebar"));
    app.frames(40);
    assert!(
        app.bounds("#settings-nav").width > 180.,
        "toggling sidebar again in settings should restore #settings-nav"
    );
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn cielon_horizon_hover_does_not_repaint_the_window() {
    let root = scratch("horizon-damage");
    let t = root.join("templates");
    live::sync_zeron(&ui(), &t).unwrap();
    let live = compose(&t, "cielon-horizon");
    let mut app = mount_at(&live.join("shell_fixture.luau"), &root.join("state"));
    assert!(app.host.run_command("shell.session_1"));
    app.frames(60);
    let (x, y) = middle(app.bounds("#liquid-composer"));
    pointer(&mut app, InputEvent::PointerMove { x, y });
    app.frames(40);
    app.ui.scene.borrow_mut().flush();
    for (rect, _) in app.ui.scene.borrow().backdrop_filters() {
        assert!(rect.height < H * 0.8, "redundant blur over desktop glass: {rect:?}");
    }
    for step in 1..=6 {
        app.ui.dispatch_with_modifiers(InputEvent::PointerMove { x: x + 15. * step as f32, y }, Modifiers::default());
        app.frame();
        let report = app.ui.scene.borrow_mut().flush();
        let area: f32 = report.damage.iter().map(|r| r.width * r.height).sum();
        assert!(area < W * H * 0.5, "composer hover repainted {area} square points");
    }
    assert!(app.error().is_none(), "{:?}", app.error());
}

fn in_front(app: &mut TestApp, over: &str, under: &str, (x, y): (f32, f32)) -> Result<(), String> {
    let a = app.target(over)?;
    let b = app.target(under)?;
    let hits = app.ui.scene.borrow().hit_test_all(x, y);
    let (ia, ib) = (hits.iter().position(|h| *h == a), hits.iter().position(|h| *h == b));
    match (ia, ib) {
        (Some(ia), Some(ib)) if ia < ib => Ok(()),
        _ => Err(format!("{over} at {ia:?}, {under} at {ib:?}, of {} under ({x}, {y})", hits.len())),
    }
}

#[test]
fn every_drop_indicator_stands_over_the_composer_it_covers() {
    let mut app = mount(&scratch("indicators"));
    open(&mut app, "Fix the build");
    split_right(&mut app, "Tidy the tests");
    let composer = middle(app.bounds("#chat-composer"));
    let left_composer = middle(app.bounds("#lane-composer-split-a1"));
    let left = app.bounds("#split-pane-a1");
    let right = app.bounds("#split-pane-a3");
    let from = row_at(&mut app, "Write the docs");
    let low = (right.x + right.width / 2., composer.1 - 110.);
    carry(&mut app, from, low, |app| {
        assert_eq!(showing(app), (true, false));
        in_front(app, "split-landing", "#chat-composer", composer).unwrap();
    });
    app.host.run_command("shell.close");
    app.frames(20);
    let from = row_at(&mut app, "Write the docs");
    let left_low = (left.x + left.width / 2., left_composer.1 - 110.);
    carry(&mut app, from, left_low, |app| {
        in_front(app, "split-landing", "#lane-composer-split-a1", left_composer).unwrap();
    });
    app.host.run_command("shell.close");
    app.frames(20);
    open(&mut app, "Tidy the tests");
    let right = app.bounds("#split-pane-a3");
    let composer = middle(app.bounds("#chat-composer"));
    let from = row_at(&mut app, "Answer the review");
    carry(&mut app, from, middle(right), |app| {
        assert_eq!(showing(app), (false, true));
        in_front(app, "#chat-drop-mention", "#chat-composer", composer).unwrap();
    });
    let left = app.bounds("#split-pane-a1");
    let left_composer = middle(app.bounds("#lane-composer-split-a1"));
    let from = row_at(&mut app, "Answer the review");
    carry(&mut app, from, (left.x + left.width / 2., left.y + left.height * 0.45), |app| {
        in_front(app, "#split-drop-mention-a1", "#lane-composer-split-a1", left_composer).unwrap();
    });
}

#[derive(Default)]
struct Host {
    chats: std::collections::BTreeMap<String, Record>,
}

#[derive(Default, Clone)]
struct Record {
    reply: Option<String>,
    tools: usize,
    running: bool,
    asking: bool,
}

impl Host {
    fn publish(&self, app: &TestApp) {
        use zgx_script::Value;
        let s = |v: &str| Value::from(v);
        let chats = self.chats.iter().map(|(id, r)| {
            let marker = Value::record([("id", s(&format!("{id}-m"))), ("role", s("assistant")), ("text", s(&format!("This is {id}")))]);
            let mut messages = vec![marker];
            let live = format!("live-{id}");
            if r.reply.is_some() || r.tools > 0 {
                let tools: Vec<Value> = (1..=r.tools)
                    .map(|n| Value::record([("id", s(&format!("t{n}"))), ("kind", s("exec")), ("verb", s("Ran")), ("target", s(&format!("tool {id} {n}")))]))
                    .collect();
                messages.push(Value::record([
                    ("id", s(&live)),
                    ("role", s("assistant")),
                    ("text", s("")),
                    ("streaming", Value::Bool(true)),
                    ("tools", Value::List(zgx_script::List::from(tools))),
                ]));
            }
            let mut session = vec![
                ("id", s(id)),
                ("state", s("ready")),
                ("running", Value::Bool(r.running)),
                ("harness", s("claude-code")),
                ("model", s("claude/opus")),
                ("effort", s("medium")),
                ("access", s("full")),
                ("project", s("atlas")),
                ("device", s("mac")),
            ];
            if r.asking {
                let option = |v: &str| Value::record([("value", s(v)), ("label", s(v))]);
                let question = Value::record([
                    ("header", s("Question")),
                    ("text", s(&format!("Which way for {id}?"))),
                    ("options", Value::List(zgx_script::List::from(vec![option("left"), option("right")]))),
                ]);
                session.push(("ask", Value::record([("request", s(&format!("q-{id}"))), ("kind", s("question")), ("question", question)])));
            }
            let draft = Value::record([("id", s(&live)), ("text", s(r.reply.as_deref().unwrap_or("")))]);
            let record = Value::record([
                ("messages", Value::List(zgx_script::List::from(messages))),
                ("draft", draft),
                ("session", Value::record(session)),
            ]);
            (id.clone(), record)
        });
        app.host.shared("fixture.chats", Value::Nil).set(Value::record(chats.collect::<Vec<_>>()));
        app.frames(30);
    }
    fn chat(&mut self, id: &str) -> &mut Record {
        self.chats.entry(id.to_string()).or_default()
    }
}

fn stream(app: &TestApp, host: &mut Host, id: &str, text: &str) {
    host.chat(id).reply = Some(text.to_string());
    host.publish(app);
}

fn run(app: &TestApp, host: &mut Host, id: &str, running: bool) {
    host.chat(id).running = running;
    host.publish(app);
}

fn route_session(app: &TestApp) -> Option<String> {
    let path = app.host.states().into_iter().find(|(n, _)| n.ends_with("shell_route_path")).map(|(_, v)| match v {
        zgx_script::Value::Str(s) => s.to_string(),
        _ => String::new(),
    })?;
    path.strip_prefix("/session/").or_else(|| path.strip_prefix("/orbit/")).map(str::to_owned)
}

fn value_of(app: &mut TestApp, target: &str) -> Option<String> {
    let node = app.target(target).ok()?;
    let opts = zgx_script::driver::TreeOptions { depth: Some(0), budget: 2, all: false };
    let (lines, hidden) = zgx_script::driver::tree_lines(&app.ui, &app.handle, Some(node), &opts);
    let line = zgx_script::driver::tree_lines_text(&lines, hidden);
    let (_, rest) = line.split_once(" =\"")?;
    Some(rest.rsplit_once('"')?.0.to_owned())
}

fn has(app: &mut TestApp, target: &str) -> bool {
    app.find(target).is_some()
}

fn shown_panes(app: &mut TestApp) -> Vec<String> {
    let tree = full_tree(app);
    let mut ids: Vec<(f32, f32, String)> = tree
        .lines()
        .filter_map(|l| {
            let id = l.split_whitespace().find_map(|w| w.strip_prefix("#split-pane-"))?.to_owned();
            let at = l.split_whitespace().find(|w| w.contains(',') && w.chars().next().is_some_and(|c| c.is_ascii_digit() || c == '-'))?;
            let (x, y) = at.split_once(',')?;
            Some((y.parse().ok()?, x.parse().ok()?, id))
        })
        .collect();
    ids.sort_by(|a, b| a.partial_cmp(b).unwrap());
    if ids.len() < 2 {
        return Vec::new();
    }
    ids.into_iter().map(|(_, _, id)| id).collect()
}

#[derive(Default, Clone)]
struct Chat {
    title: String,
    draft: String,
}

fn composer_of(id: &str, focused: bool) -> String {
    if focused { "#chat-composer-dock".to_string() } else { format!("#lane-composer-split-{id}") }
}

fn shows_its_own(app: &mut TestApp, host: &Host, c: &Chat, id: &str, scope: &str, focused: bool, when: &str) {
    let r = host.chats.get(id).cloned().unwrap_or_default();
    assert!(has(app, &format!("{scope} >> ~\"This is {id}\"")), "{when}: {id} shows its own transcript");
    if let Some(s) = &r.reply {
        assert!(has(app, &format!("{scope} >> ~\"{s}\"")), "{when}: {id} shows its reply as it streams: {s}");
    }
    if r.tools > 0 {
        let n = r.tools;
        assert!(has(app, &format!("{scope} >> ~\"Ran {n} command\"")), "{when}: {id} shows its {n} tool calls");
    }
    let composer = composer_of(id, focused);
    let question = has(app, &format!("{composer} >> role:radiogroup \"Which way for {id}?\""));
    assert_eq!(question, r.asking, "{when}: {id}'s question shows ({})", r.asking);
    if !r.asking {
        let textbox = format!("{composer} >> role:textbox");
        assert_eq!(value_of(app, &textbox).unwrap_or_default(), c.draft, "{when}: {id}'s own draft");
        let running = has(app, &format!("{composer} >> role:button \"Stop\"")) || has(app, &format!("{composer} >> role:button \"Queue message\""));
        assert_eq!(running, r.running, "{when}: {id} shows its own status (running {})", r.running);
    }
}

fn check(app: &mut TestApp, host: &Host, chats: &std::collections::BTreeMap<String, Chat>, when: &str) {
    let route = route_session(app);
    let panes = shown_panes(app);
    if panes.is_empty() {
        if let Some(r) = &route
            && !host.chats.get(r).is_some_and(|c| c.asking)
        {
            let c = &chats[r];
            assert_eq!(value_of(app, "#chat-composer >> role:textbox").unwrap_or_default(), c.draft, "{when}: {r} alone, its draft");
        }
        return;
    }
    let route = route.unwrap_or_else(|| panic!("{when}: a split showing off a session"));
    assert!(panes.contains(&route), "{when}: the route {route} isn't one of the panes {panes:?}");
    let page = app.bounds("shell-page");
    let mut focused = Vec::new();
    for id in &panes {
        let c = &chats[id];
        let pane = format!("#split-pane-{id}");
        let b = app.bounds(&pane);
        if near(b.x, page.x) && near(b.y, page.y) && near(b.width, page.width) && near(b.height, page.height) {
            focused.push(id.clone());
        }
        for other in panes.iter().filter(|o| *o != id) {
            assert!(!has(app, &format!("{pane} >> ~\"This is {other}\"")), "{when}: {id} shows {other}'s transcript");
        }
        shows_its_own(app, host, c, id, &pane, *id == route, when);
        let at_end = app
            .host
            .states()
            .into_iter()
            .find(|(n, _)| n.ends_with(&format!("transcript_at_end.lane.split-{id}")))
            .map(|(_, v)| matches!(v, zgx_script::Value::Bool(true)));
        assert_ne!(at_end, Some(false), "{when}: {id} follows its end");
    }
    assert_eq!(focused, vec![route.clone()], "{when}: exactly one pane focused, the route's ({panes:?})");
    let title = &chats[&route].title;
    assert!(has(app, &format!("#session-tabs >> role:tab \"{title}\"")), "{when}: the tab showing says {title}");
}

fn split_into(app: &mut TestApp, title: &str, side: &str) {
    let page = app.bounds("shell-page");
    let to = match side {
        "left" => (page.x + 20., page.y + page.height * 0.4),
        "right" => (page.x + page.width - 20., page.y + page.height * 0.4),
        _ => (page.x + page.width / 2., page.y + 40.),
    };
    drag_row_to(app, title, to.0, to.1);
}

fn focus_pane(app: &mut TestApp, id: &str) {
    let b = app.bounds(&format!("#split-pane-{id}"));
    let (x, y) = (b.x + 40., b.y + 17.);
    let button = PointerButton::Primary;
    pointer(app, InputEvent::PointerMove { x, y });
    pointer(app, InputEvent::PointerDown { x, y, button });
    pointer(app, InputEvent::PointerUp { x, y, button });
    app.ui.input.forget_clicks();
    app.frames(10);
}

const TITLES: [(&str, &str); 5] =
    [("a1", "Fix the build"), ("a2", "Write the docs"), ("a3", "Tidy the tests"), ("b1", "Ship the release"), ("b2", "Answer the review")];

fn chats() -> std::collections::BTreeMap<String, Chat> {
    TITLES.iter().map(|(id, t)| (id.to_string(), Chat { title: t.to_string(), ..Default::default() })).collect()
}

#[test]
fn a_pane_out_of_focus_is_live_and_gaining_focus_changes_nothing() {
    let mut app = mount(&scratch("live"));
    let mut host = Host::default();
    let mut c = chats();
    open(&mut app, "Fix the build");
    split_right(&mut app, "Tidy the tests");
    check(&mut app, &host, &c, "split");
    for n in 1..=5 {
        stream(&app, &mut host, "a1", &format!("stream a1 {n}"));
        if n == 3 {
            host.chat("a1").tools = 1;
            host.publish(&app);
        }
        check(&mut app, &host, &c, &format!("a1 streaming {n}"));
    }
    run(&app, &mut host, "a1", true);
    check(&mut app, &host, &c, "a1 running");
    app.fill("#chat-composer >> role:textbox", "for a3");
    app.frames(5);
    c.get_mut("a3").unwrap().draft = "for a3".into();
    check(&mut app, &host, &c, "a3's draft");
    focus_pane(&mut app, "a1");
    check(&mut app, &host, &c, "a1 focused");
    app.fill("#chat-composer >> role:textbox", "for a1");
    app.frames(5);
    c.get_mut("a1").unwrap().draft = "for a1".into();
    focus_pane(&mut app, "a3");
    host.chat("a1").asking = true;
    host.publish(&app);
    check(&mut app, &host, &c, "a1 asks, out of focus");
    focus_pane(&mut app, "a1");
    check(&mut app, &host, &c, "a1 asks, focused");
    host.chat("a1").asking = false;
    host.publish(&app);
    check(&mut app, &host, &c, "a1 answered");
    app.click("#titlebar >> role:button \"Panel\"");
    app.frames(40);
    assert!(app.bounds("#shell-files").width > 1., "a1's panel opened");
    for id in ["a1", "a3"] {
        assert!(!has(&mut app, &format!("#split-pane-{id} >> #panel")), "the panel isn't in {id}'s pane");
    }
    focus_pane(&mut app, "a3");
    app.frames(40);
    check(&mut app, &host, &c, "a3 focused, a1's panel");
    let places: Vec<String> = app.host.states().into_iter().map(|(n, _)| n).filter(|n| n.contains("chat_split_anchor_")).collect();
    assert!(places.iter().any(|n| n.ends_with("_a1")) && places.iter().any(|n| n.ends_with("_a3")), "{places:?}");
}

#[test]
fn the_side_opened_wins_in_a_split() {
    use zgx_script::Value;
    let row = |ids: &[&str]| {
        let leaf = |id: &str| Value::record([("kind", Value::from("leaf")), ("id", Value::from(id))]);
        let kids: Vec<Value> = ids.iter().map(|id| leaf(id)).collect();
        Value::List(zgx_script::List::from(vec![Value::record([("kind", Value::from("row")), ("children", Value::List(zgx_script::List::from(kids)))])]))
    };
    const PANEL: &str = "#titlebar >> role:button \"Panel\"";
    const SIDEBAR: &str = "#titlebar >> role:button \"Toggle sidebar\"";
    for (ids, least) in [(&["a1", "a2"][..], 288.), (&["a1", "a2", "a3"][..], 230.)] {
        let mut app = mount(&scratch(&format!("wins-{}", ids.len())));
        app.ui.scene.borrow_mut().resize(1100., H);
        app.frames(30);
        app.host.set_state("screens/shell/split.luau::inset_split_trees", row(ids)).unwrap();
        open(&mut app, "Fix the build");
        app.frames(40);
        let when = format!("{} panes at 1100", ids.len());
        let shown = |app: &mut TestApp, what: &str| app.bounds(what).width > 1.;
        let had_sidebar = shown(&mut app, "shell-sidebar");
        app.click(PANEL);
        app.frames(60);
        assert_eq!(app.bounds("shell-files").width, 360., "{when}: the panel, at its least");
        assert!(!shown(&mut app, "shell-sidebar"), "{when}: the sidebar gave way for it");
        for id in ids {
            let w = app.bounds(&format!("#split-pane-{id}")).width;
            assert!(w >= least, "{when}: {id} is {w} wide, beside the panel");
        }
        app.click(PANEL);
        app.frames(60);
        assert_eq!(shown(&mut app, "shell-sidebar"), had_sidebar, "{when}: the sidebar as it was");
        app.click(PANEL);
        app.frames(60);
        app.click(SIDEBAR);
        app.frames(60);
        assert!(shown(&mut app, "shell-sidebar"), "{when}: the sidebar asked for");
        assert!(!shown(&mut app, "shell-files"), "{when}: the panel gave way for it");
        app.click(SIDEBAR);
        app.frames(60);
        assert!(!shown(&mut app, "shell-sidebar"), "{when}: the sidebar folded");
        assert!(shown(&mut app, "shell-files"), "{when}: the panel is back");
    }
}

#[test]
fn a_side_giving_way_steps_nothing() {
    use zgx_script::Value;
    let leaf = |id: &str| Value::record([("kind", Value::from("leaf")), ("id", Value::from(id))]);
    let kids = vec![leaf("a1"), leaf("a2")];
    let tree = Value::List(zgx_script::List::from(vec![Value::record([("kind", Value::from("row")), ("children", Value::List(zgx_script::List::from(kids)))])]));
    let mut app = mount(&scratch("no-steps"));
    app.ui.scene.borrow_mut().resize(1100., H);
    app.frames(30);
    app.host.set_state("screens/shell/split.luau::inset_split_trees", tree).unwrap();
    open(&mut app, "Fix the build");
    app.frames(60);
    const MOST: f32 = 80.;
    const PANEL_MOST: f32 = 100.;
    for (when, click) in [("the panel opened", "#titlebar >> role:button \"Panel\""), ("the sidebar opened", "#titlebar >> role:button \"Toggle sidebar\"")] {
        let sample = |app: &mut TestApp| {
            let (a1, a2) = (app.bounds("#split-pane-a1"), app.bounds("#split-pane-a2"));
            [app.bounds("#session-tabs-scroll").x, a1.x, a1.width, app.bounds("shell-files").x, a2.x + a2.width]
        };
        const NAMES: [&str; 5] = ["the tabs' start", "a1's left", "a1's width", "the panel's left", "a2's right"];
        let mut was = sample(&mut app);
        app.click(click);
        for f in 0..24 {
            let now = sample(&mut app);
            for i in 0..NAMES.len() {
                let most = if i >= 3 { PANEL_MOST } else { MOST };
                assert!((was[i] - now[i]).abs() <= most, "{when}, frame {f}: {} stepped from {} to {}", NAMES[i], was[i], now[i]);
            }
            was = now;
            app.frame();
        }
        app.frames(30);
    }
}

#[test]
fn two_hundred_random_steps_keep_every_pane_its_own_chat() {
    const WIDE: f32 = 2200.;
    let mut app = mount(&scratch("random"));
    app.ui.scene.borrow_mut().resize(WIDE, H);
    app.frames(30);
    let mut host = Host::default();
    let mut c = chats();
    let mut seed: u64 = 0x5eed_0f_2e0;
    let mut next = |n: usize| -> usize {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((seed >> 33) as usize) % n
    };
    open(&mut app, "Fix the build");
    let mut log: Vec<String> = Vec::new();
    for step in 0..200 {
        let panes = shown_panes(&mut app);
        let route = route_session(&app);
        let others: Vec<String> = panes.iter().filter(|p| Some((*p).clone()) != route).cloned().collect();
        let what = match next(14) {
            0 if panes.len() >= 2 => {
                let id = panes[next(panes.len())].clone();
                focus_pane(&mut app, &id);
                format!("focus {id}")
            }
            1 => {
                let (id, title) = TITLES[next(TITLES.len())];
                open(&mut app, title);
                format!("open {id}")
            }
            2 if route.is_some() && panes.len() < 4 => {
                let out: Vec<&(&str, &str)> = TITLES.iter().filter(|(id, _)| !panes.iter().any(|p| p == id) && Some(id.to_string()) != route).collect();
                if out.is_empty() {
                    continue;
                }
                let (id, title) = *out[next(out.len())];
                let side = ["left", "right", "top"][next(3)];
                split_into(&mut app, title, side);
                format!("split {id} {side}")
            }
            3 if panes.len() >= 2 => {
                app.host.run_command("shell.close");
                app.frames(20);
                format!("close {route:?}")
            }
            4 if route.is_some() && !host.chats.get(route.as_ref().unwrap()).is_some_and(|r| r.asking) => {
                let r = route.clone().unwrap();
                let text = format!("{r} draft {step}");
                app.hover("#shell-drag");
                app.frames(30);
                app.fill("#chat-composer >> role:textbox", &text);
                app.frames(4);
                c.get_mut(&r).unwrap().draft = text;
                format!("type in {r}")
            }
            5 if !others.is_empty() => {
                let id = others[next(others.len())].clone();
                stream(&app, &mut host, &id, &format!("stream {id} {step}"));
                if next(3) == 0 {
                    host.chat(&id).tools += 1;
                    host.publish(&app);
                }
                format!("stream into {id}")
            }
            6 if !panes.is_empty() => {
                let id = panes[next(panes.len())].clone();
                let on = !host.chats.get(&id).is_some_and(|r| r.running);
                run(&app, &mut host, &id, on);
                format!("{id} running {on}")
            }
            7 if !panes.is_empty() => {
                let id = panes[next(panes.len())].clone();
                let on = !host.chats.get(&id).is_some_and(|r| r.asking);
                host.chat(&id).asking = on;
                host.publish(&app);
                format!("{id} asking {on}")
            }
            8 => {
                app.host.reload().expect("the reload failed");
                app.frames(30);
                "reload".to_string()
            }
            10..=13 if route.is_some() => {
                let r = route.clone().unwrap();
                if app.bounds("#shell-files").width < 2. {
                    app.click("#titlebar >> role:button \"Panel\"");
                    app.frames(40);
                }
                let source = ["pr", "file", "url", "terminal"][next(4)];
                opens_a_tab(&mut app, &r, source, &format!("step {step}"));
                format!("panel {r}: open a {source}")
            }
            9 => {
                let w = 1100. + next(400) as f32;
                app.ui.scene.borrow_mut().resize(w, H);
                app.frames(6);
                app.ui.scene.borrow_mut().resize(WIDE, H);
                app.frames(10);
                format!("resize {w}")
            }
            _ => continue,
        };
        log.push(what.clone());
        let when = format!("step {step} ({what}; after {:?})", &log[log.len().saturating_sub(6)..]);
        check(&mut app, &host, &c, &when);
        assert!(app.error().is_none(), "{when}: {:?}", app.error());
    }
    assert!(log.len() >= 120, "most steps did something: {}", log.len());
    for kind in ["open a", "split a", "focus a", "close", "reload", "asking true", "stream into"] {
        let n = log.iter().filter(|w| w.contains(kind)).count();
        eprintln!("{kind}: {n}");
    }
    let panel = log.iter().filter(|w| w.starts_with("panel ")).count();
    assert!(panel >= 20, "the panel got its share: {panel} of {}", log.len());
}

fn state_of(app: &TestApp, name: &str) -> zgx_script::Value {
    app.host
        .states()
        .into_iter()
        .find(|(n, _)| n == name || n.ends_with(&format!("::{name}")))
        .map(|(_, v)| v)
        .unwrap_or_default()
}

fn panel_active(app: &TestApp, chat: &str) -> Option<String> {
    let sessions = state_of(app, "panel_sessions");
    match sessions.field(&format!("chat:{chat}"))?.field("active")? {
        zgx_script::Value::Str(s) => Some(s.to_string()),
        _ => None,
    }
}

fn opens_a_tab(app: &mut TestApp, chat: &str, source: &str, when: &str) {
    assert!(app.host.run_command(&format!("fixture.open_{source}")), "{when}: fixture.open_{source}");
    app.frames(20);
    let active = panel_active(app, chat).unwrap_or_else(|| panic!("{when}: {source} opened no tab"));
    assert!(has(app, &format!("#panel-strip >> #panel-tab-{active}")), "{when}: the {source}'s tab shows in the strip");
}

fn mount_visuals(fixture: &Path, storage: &Path, w: f32) -> TestApp {
    let (fixture, storage) = (fixture.to_path_buf(), storage.to_path_buf());
    let app = TestApp::new(move |runtime| {
        let host = ScriptHost::new(runtime, fixture).storage(storage);
        crate::visuals::register(&host);
        host
    });
    app.ui.scene.borrow_mut().resize(w, 820.);
    app.frames(30);
    app
}

fn visual_source(name: &str) -> String {
    let fixture = std::fs::read_to_string(ui().join("visuals_fixture.luau")).unwrap();
    let at = fixture.find(&format!("name = \"{name}\"")).unwrap();
    let from = at + fixture[at..].find("source = [[").unwrap() + "source = [[".len();
    let to = from + fixture[from..].find("]]").unwrap();
    fixture[from..to].to_string()
}

fn reply_of_visuals(app: &TestApp, ids: &[(&str, bool)]) {
    use zgx_script::Value;
    let s = |v: &str| Value::from(v);
    let words = "A paragraph of the reply, long enough to wrap over a few lines at the chat's width, so its text lays out as a real reply's does, with more after it.";
    let chats: Vec<(String, Value)> = ids
        .iter()
        .map(|(id, visuals)| {
            let mut blocks = vec![Value::record([("id", s("b0")), ("kind", s("text")), ("text", s(words))])];
            for (n, name) in ["dashboard", "charts", "scene", "canvas"].iter().enumerate() {
                blocks.push(if *visuals {
                    Value::record([("id", s(&format!("v:{id}-{name}"))), ("kind", s("visual")), ("title", s(name)), ("source", s(&visual_source(name)))])
                } else {
                    Value::record([("id", s(&format!("t{n}"))), ("kind", s("text")), ("text", s(words))])
                });
                blocks.push(Value::record([("id", s(&format!("w{n}"))), ("kind", s("text")), ("text", s(words))]));
            }
            let messages = vec![
                Value::record([("id", s(&format!("{id}-q"))), ("role", s("user")), ("text", s("Show me the numbers."))]),
                Value::record([("id", s(&format!("{id}-r"))), ("role", s("assistant")), ("text", s("")), ("blocks", Value::List(zgx_script::List::from(blocks)))]),
            ];
            let session = Value::record([("id", s(id)), ("state", s("ready")), ("running", Value::Bool(false))]);
            (id.to_string(), Value::record([("messages", Value::List(zgx_script::List::from(messages))), ("session", session)]))
        })
        .collect();
    app.host.shared("fixture.chats", Value::Nil).set(Value::record(chats));
}

fn toggle_cost(app: &mut TestApp) -> (u64, f64, f64) {
    app.wait_until(|app| app.find("~\"Loading \"").is_none());
    app.frames(40);
    let calls = app.calls();
    let mut most: f64 = 0.;
    let mut all = 0.;
    let mut each: Vec<f64> = Vec::new();
    for _ in 0..2 {
        app.click("#titlebar >> role:button \"Panel\"");
        for _ in 0..30 {
            let t = std::time::Instant::now();
            app.frame();
            let ms = t.elapsed().as_secs_f64() * 1000.;
            most = most.max(ms);
            all += ms;
            each.push(ms);
        }
    }
    each.sort_by(|a, b| a.partial_cmp(b).unwrap());
    eprintln!("MEASURE   median frame {:.2} ms, p90 {:.2} ms", each[each.len() / 2], each[each.len() * 9 / 10]);
    (app.calls() - calls, most, all)
}

#[test]
#[ignore = "a measurement: cargo test --bin zeron-zgx panel_toggle_over_visuals -- --ignored --nocapture"]
fn panel_toggle_over_visuals_measured() {
    let root = scratch("toggle-v2");
    let t = root.join("templates");
    live::sync_zeron(&ui(), &t).unwrap();
    let v2 = compose(&t, "zeron-v2").join("shell_fixture.luau");
    for (label, fixture) in [("v3", ui().join("shell_fixture.luau")), ("v2", v2)] {
        for (chat, visuals) in [("a1", false), ("a1", true)] {
            for w in [1100., 1500.] {
                let mut app = mount_visuals(&fixture, &scratch(&format!("toggle-{visuals}-{w}")), w);
                open(&mut app, "Fix the build");
                reply_of_visuals(&app, &[(chat, visuals)]);
                let (calls, most, all) = toggle_cost(&mut app);
                eprintln!("MEASURE {label} w{w} visuals={visuals}: {calls} script calls, frames {all:.1} ms in all, {most:.1} ms the most");
            }
        }
    }
    for visuals in [false, true] {
        let mut app = mount_visuals(&ui().join("shell_fixture.luau"), &scratch(&format!("toggle-split-{visuals}")), 1500.);
        open(&mut app, "Fix the build");
        split_right(&mut app, "Tidy the tests");
        reply_of_visuals(&app, &[("a1", visuals), ("a3", visuals)]);
        let (calls, most, all) = toggle_cost(&mut app);
        eprintln!("MEASURE v3 split w1500 visuals={visuals}: {calls} script calls, frames {all:.1} ms in all, {most:.1} ms the most");
    }
}



#[test]
fn a_panel_toggle_reflows_a_chat_of_visuals_live() {
    let toggle = |visuals: bool| -> (u64, std::collections::BTreeSet<i64>, std::collections::BTreeSet<i64>) {
        let mut app = mount_visuals(&ui().join("shell_fixture.luau"), &scratch(&format!("once-{visuals}")), 1100.);
        open(&mut app, "Fix the build");
        reply_of_visuals(&app, &[("a1", visuals)]);
        app.wait_until(|app| app.find("~\"Loading \"").is_none());
        app.frames(40);
        let calls = app.calls();
        let (mut transcript, mut chart) = (std::collections::BTreeSet::new(), std::collections::BTreeSet::new());
        for _ in 0..2 {
            app.click("#titlebar >> role:button \"Panel\"");
            for _ in 0..30 {
                app.frame();
                transcript.insert(app.bounds("#chat-session >> #transcript").width.round() as i64);
                if visuals {
                    let plot = app.target("#chat-session >> .chart-plot[1]");
                    if let Ok(node) = plot {
                        chart.insert(app.ui.scene.borrow().bounds(node).width.round() as i64);
                    }
                }
            }
        }
        (app.calls() - calls, transcript, chart)
    };
    let (_, plain_widths, _) = toggle(false);
    let (_, widths, chart) = toggle(true);
    assert!(plain_widths.len() >= 8 && widths.len() >= 8, "the transcript took {widths:?} (plain {plain_widths:?})");
    assert!(chart.len() >= 8, "a chart took {chart:?}");
}


#[test]
fn a_new_chat_s_page_stays_a_card_as_the_sidebar_folds() {
    let mut app = mount(&scratch("card"));
    app.frames(30);
    let sample = |app: &mut TestApp, what: &str| {
        for f in 0..40 {
            std::thread::sleep(std::time::Duration::from_millis(8));
            app.frame();
            let fill = app.opacity("shell-page-card");
            let top = app.bounds("shell-page").y;
            assert!((fill - 1.).abs() < 0.01, "{what}, frame {f}: the card's fill at {fill}");
            assert!(near(top, 42.), "{what}, frame {f}: the page's top at {top}");
        }
    };
    sample(&mut app, "at rest");
    app.click("#titlebar >> role:button \"Toggle sidebar\"");
    sample(&mut app, "folding");
    assert_eq!(app.bounds("shell-page").width, W - 10., "the window's edge each side of it");
    app.click("#titlebar >> role:button \"Toggle sidebar\"");
    sample(&mut app, "coming back");
}

fn long_chats(app: &TestApp, ids: &[&str], streaming: Option<(&str, usize)>) {
    use zgx_script::Value;
    let s = |v: &str| Value::from(v);
    let para = "The layout pass runs first and measures each row, then the paint pass draws what changed; a long reply wraps over several lines at the chat's width, as a real one does, with a list and some code after it.";
    let chats: Vec<(String, Value)> = ids
        .iter()
        .map(|id| {
            let mut messages = Vec::new();
            for n in 0..12 {
                messages.push(Value::record([("id", s(&format!("{id}-q{n}"))), ("role", s("user")), ("text", s("And then?"))]));
                messages.push(Value::record([("id", s(&format!("{id}-r{n}"))), ("role", s("assistant")), ("text", s(&format!("Reply {n} of {id}. {para}\n\n{para}\n\n- one\n- two\n\n```rust\nfn main() {{}}\n```")))]));
            }
            let mut draft = Value::record([("id", s("")), ("text", s(""))]);
            if let Some((sid, words)) = streaming
                && sid == *id
            {
                messages.push(Value::record([("id", s(&format!("{id}-live"))), ("role", s("assistant")), ("text", s("")), ("streaming", Value::Bool(true))]));
                let text: Vec<&str> = para.split(' ').cycle().take(words).collect();
                draft = Value::record([("id", s(&format!("{id}-live"))), ("text", s(&text.join(" ")))]);
            }
            let session = Value::record([("id", s(id)), ("state", s("ready")), ("running", Value::Bool(streaming.is_some_and(|(sid, _)| sid == *id)))]);
            (id.to_string(), Value::record([("messages", Value::List(zgx_script::List::from(messages))), ("draft", draft), ("session", session)]))
        })
        .collect();
    app.host.shared("fixture.chats", Value::Nil).set(Value::record(chats));
}

fn spread(mut v: Vec<f64>) -> (f64, f64) {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    (v[v.len() / 2], v[(v.len() * 95 / 100).min(v.len() - 1)])
}

fn timed(app: &mut TestApp) -> f64 {
    let t = std::time::Instant::now();
    app.frame();
    t.elapsed().as_secs_f64() * 1000.
}

fn costs(fixture: &Path, count: usize) -> String {
    const IDS: [&str; 6] = ["a1", "a2", "a3", "b1", "b2", "m1"];
    let mut app = mount_at(fixture, &scratch(&format!("perf-{count}")));
    app.ui.scene.borrow_mut().resize(1600., 1000.);
    assert!(app.host.run_command("many"));
    app.frames(30);
    let ids = &IDS[..count];
    long_chats(&app, &IDS, None);
    if count > 1 {
        use zgx_script::Value;
        let leaf = |id: &str| Value::record([("kind", Value::from("leaf")), ("id", Value::from(id))]);
        let kids: Vec<Value> = ids.iter().map(|id| leaf(id)).collect();
        let tree = Value::record([("kind", Value::from("row")), ("children", Value::List(zgx_script::List::from(kids)))]);
        let set = app.host.set_state("screens/shell/split.luau::inset_split_trees", Value::List(zgx_script::List::from(vec![tree])));
        assert!(set.is_ok(), "{set:?}");
    }
    open(&mut app, "Fix the build");
    app.frames(60);
    let shown = panes(&mut app).max(1);
    let opts = zgx_script::driver::TreeOptions { depth: None, budget: usize::MAX, all: true };
    app.ui.prepare_frame();
    let nodes = zgx_script::driver::tree_lines(&app.ui, &app.handle, None, &opts).0.len();
    let calls = app.calls();
    let idle: f64 = (0..120).map(|_| timed(&mut app)).sum();
    let idle_calls = app.calls() - calls;
    let calls = app.calls();
    let mut stream = Vec::new();
    for n in 1..=60 {
        long_chats(&app, &IDS, Some(("a1", 4 * n)));
        stream.push(timed(&mut app));
    }
    let stream_calls = (app.calls() - calls) / 60;
    let edge = app.bounds("#shell-sidebar >> \"Resize sidebar\"");
    let (x, y) = (edge.x + edge.width / 2., edge.y + edge.height / 2.);
    let button = PointerButton::Primary;
    app.ui.dispatch_with_modifiers(InputEvent::PointerMove { x, y }, Modifiers::default());
    app.ui.dispatch_with_modifiers(InputEvent::PointerDown { x, y, button }, Modifiers::default());
    let mut drag = Vec::new();
    for step in (1..=30).chain((0..30).rev()) {
        app.ui.dispatch_with_modifiers(InputEvent::PointerMove { x: x + 4. * step as f32, y }, Modifiers::default());
        drag.push(timed(&mut app));
    }
    app.ui.dispatch_with_modifiers(InputEvent::PointerUp { x, y, button }, Modifiers::default());
    let settle = (0..5).map(|_| timed(&mut app)).fold(0., f64::max);
    let ((s50, s95), (d50, d95)) = (spread(stream), spread(drag));
    format!(
        "{shown} pane(s) | {nodes} nodes | idle 120 frames {idle:.2} ms, {idle_calls} script calls | stream p50 {s50:.2} p95 {s95:.2} ms, {stream_calls} calls/frame | sidebar drag p50 {d50:.2} p95 {d95:.2} ms, settle {settle:.2} ms"
    )
}

#[test]
#[ignore = "a measurement: cargo test --release --bin zeron-zgx costs_of_v2_inset_and_v3 -- --ignored --nocapture"]
fn costs_of_v2_inset_and_v3_measured() {
    let root = scratch("costs");
    let t = root.join("templates");
    let from = std::env::var("COSTS_UI").map(PathBuf::from).unwrap_or_else(|_| ui());
    let only = std::env::var("COSTS_ONLY").ok();
    live::sync_zeron(&from, &t).unwrap();
    let pkg = std::env::var("INSET_PKG").expect("INSET_PKG: the decoded Inset package");
    for (rel, path) in live::files(Path::new(&pkg), |rel| rel.ends_with(".luau") && rel != "screens/shell/init.luau") {
        let to = t.join("inset").join(&rel);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::copy(path, to).unwrap();
    }
    std::fs::write(t.join("inset/zeron-template.json"), r#"{"id":"inset","name":"Inset"}"#).unwrap();
    let mut rows = Vec::new();
    for (label, id, panes) in [("v2", "zeron-v2", vec![1]), ("Inset", "inset", vec![1, 2, 4, 6]), ("v3", live::BUILTIN, vec![1, 2, 4, 6])] {
        if only.as_deref().is_some_and(|o| o != label) {
            continue;
        }
        let at = root.join(format!("live-{label}"));
        let _ = std::fs::remove_dir_all(&at);
        let fixture = compose(&t, id);
        std::fs::rename(&fixture, &at).unwrap();
        for n in panes {
            rows.push(format!("{label}: {}", costs(&at.join("shell_fixture.luau"), n)));
            eprintln!("COST {}", rows.last().unwrap());
        }
    }
}

fn text_box(app: &mut TestApp, scope: &str, words: &str) -> Option<Rect> {
    let node = app.target(&format!("{scope} >> ~\"{words}\"")).ok()?;
    Some(app.ui.scene.borrow().bounds(node))
}

fn drag_sidebar<T>(app: &mut TestApp, by: f32, mut watch: impl FnMut(&mut TestApp) -> T) -> Vec<T> {
    let edge = app.bounds("#shell-sidebar >> \"Resize sidebar\"");
    let (x, y) = (edge.x + edge.width / 2., edge.y + edge.height / 2.);
    let (button, m) = (PointerButton::Primary, Modifiers::default());
    app.ui.dispatch_with_modifiers(InputEvent::PointerMove { x, y }, m);
    app.ui.dispatch_with_modifiers(InputEvent::PointerDown { x, y, button }, m);
    let mut seen = Vec::new();
    for step in 1..=20 {
        app.ui.dispatch_with_modifiers(InputEvent::PointerMove { x: x + by * step as f32 / 20., y }, m);
        app.frame();
        seen.push(watch(app));
    }
    app.ui.dispatch_with_modifiers(InputEvent::PointerUp { x: x + by, y, button }, m);
    app.ui.input.forget_clicks();
    seen
}

const DRAG_ROOM: f32 = 2000.;

#[test]
fn a_dragged_edge_reflows_the_page_live_keeping_the_reading_place() {
    for panes in [1usize, 4] {
        const IDS: [&str; 4] = ["a1", "a2", "a3", "b1"];
        let mut app = mount(&scratch(&format!("edge-{panes}")));
        app.ui.scene.borrow_mut().resize(DRAG_ROOM, H);
        app.frames(10);
        long_chats(&app, &IDS, None);
        if panes > 1 {
            use zgx_script::Value;
            let kids: Vec<Value> = IDS[..panes].iter().map(|id| Value::record([("kind", Value::from("leaf")), ("id", Value::from(*id))])).collect();
            let tree = Value::record([("kind", Value::from("row")), ("children", Value::List(zgx_script::List::from(kids)))]);
            app.host.set_state("screens/shell/split.luau::inset_split_trees", Value::List(zgx_script::List::from(vec![tree]))).unwrap();
        }
        open(&mut app, "Fix the build");
        app.frames(30);
        let scope = if panes > 1 { "#split-pane-a1" } else { "#chat-session" };
        let list = format!("{scope} >> #transcript");
        app.scroll(&list, -2500.);
        for _ in 0..30 {
            std::thread::sleep(std::time::Duration::from_millis(16));
            app.frame();
        }
        let view = app.bounds(&list);
        let node = app.target(&list).unwrap();
        let opts = zgx_script::driver::TreeOptions { depth: None, budget: usize::MAX, all: false };
        let (lines, hidden) = zgx_script::driver::tree_lines(&app.ui, &app.handle, Some(node), &opts);
        let reading = zgx_script::driver::tree_lines_text(&lines, hidden)
            .lines()
            .filter_map(|l| {
                let id = l.split_whitespace().next()?.to_owned();
                let (_, rest) = l.split_once("text \"")?;
                let (words, at) = rest.split_once("\" ")?;
                let y: f32 = at.split_whitespace().next()?.split(',').nth(1)?.parse().ok()?;
                (y >= view.y && words.len() > 12).then_some((y, id))
            })
            .min_by(|a, b| a.0.partial_cmp(&b.0).unwrap())
            .map(|(_, id)| id)
            .expect("text in view");
        let before = app.bounds(&reading);
        let widths = drag_sidebar(&mut app, 120., |app| app.bounds(&list).width.round() as i64);
        let distinct: std::collections::BTreeSet<i64> = widths.iter().copied().collect();
        assert!(distinct.len() >= 15, "{panes} pane(s): the transcript followed the edge: {widths:?}");
        for _ in 0..20 {
            std::thread::sleep(std::time::Duration::from_millis(16));
            app.frame();
        }
        let now = app.bounds(&reading);
        assert!((now.y - before.y).abs() <= 2., "{panes} pane(s): the reading place kept: {reading} from {} to {}", before.y, now.y);
    }
}

#[test]
fn what_is_being_read_stands_still_at_every_frame_of_a_drag() {
    for (panes, room) in [(1usize, 1000f32), (2, 1400.), (4, 2000.)] {
        const IDS: [&str; 4] = ["a1", "a2", "a3", "b1"];
        let mut app = mount(&scratch(&format!("edge-frames-{panes}")));
        app.ui.scene.borrow_mut().resize(room, H);
        app.frames(10);
        long_chats(&app, &IDS, None);
        if panes > 1 {
            split_of(&mut app, &IDS[..panes]);
        }
        open(&mut app, "Fix the build");
        app.frames(30);
        let scope = if panes > 1 { "#split-pane-a1" } else { "#chat-session" };
        let list = format!("{scope} >> #transcript");
        app.scroll(&list, -2500.);
        for _ in 0..30 {
            std::thread::sleep(std::time::Duration::from_millis(16));
            app.frame();
        }
        let view = app.bounds(&list);
        let node = app.target(&list).unwrap();
        let opts = zgx_script::driver::TreeOptions { depth: None, budget: usize::MAX, all: false };
        let (lines, hidden) = zgx_script::driver::tree_lines(&app.ui, &app.handle, Some(node), &opts);
        let reading = zgx_script::driver::tree_lines_text(&lines, hidden)
            .lines()
            .filter_map(|l| {
                let id = l.split_whitespace().next()?.to_owned();
                let (_, rest) = l.split_once("text \"")?;
                let (words, at) = rest.split_once("\" ")?;
                let y: f32 = at.split_whitespace().next()?.split(',').nth(1)?.parse().ok()?;
                (y >= view.y && words.len() > 12).then_some((y, id))
            })
            .min_by(|a, b| a.0.partial_cmp(&b.0).unwrap())
            .map(|(_, id)| id)
            .expect("text in view");
        let before = app.bounds(&reading);
        let seen = drag_sidebar(&mut app, 240., |app| {
            let b = app.bounds(&reading);
            (b.y, b.height)
        });
        assert!(seen.iter().any(|(_, h)| *h > before.height), "{panes} pane(s): the drag rewrapped what's read: {seen:?}");
        for (y, h) in &seen {
            assert!((y - before.y).abs() <= 2., "{panes} pane(s): {reading} stood at {} and went to {y}, {h} tall: {seen:?}", before.y);
        }
    }
}

fn drag_script(panes_n: usize) -> u64 {
    drag_script_of(&ui().join("shell_fixture.luau"), panes_n)
}

fn drag_script_of(fixture: &Path, panes_n: usize) -> u64 {
    const IDS: [&str; 4] = ["a1", "a2", "a3", "b1"];
    let mut app = mount_at(fixture, &scratch(&format!("drag-script-{panes_n}")));
    app.ui.scene.borrow_mut().resize(DRAG_ROOM, H);
    app.frames(10);
    assert!(app.host.run_command("many"));
    app.frames(30);
    long_chats(&app, &IDS, None);
    split_of(&mut app, &IDS[..panes_n]);
    open(&mut app, "Fix the build");
    app.frames(60);
    let calls = app.calls();
    drag_sidebar(&mut app, 120., |_| ());
    let per_frame = (app.calls() - calls) / 20;
    eprintln!("RESIZE-CALLS {panes_n} panes: {per_frame}");
    per_frame
}

#[test]
fn a_dragged_sidebar_edge_builds_no_list() {
    let (one, four) = (drag_script(1), drag_script(4));
    assert!(one <= 170, "{one} script calls a frame with one chat");
    assert!(four - one <= 3 * 45, "{one} script calls a frame with one chat, {four} with four");
}

#[test]
fn v2_s_dragged_sidebar_edge_builds_no_list() {
    let t = scratch("v2-drag").join("templates");
    live::sync_zeron(&ui(), &t).unwrap();
    let calls = drag_script_of(&compose(&t, "zeron-v2").join("shell_fixture.luau"), 1);
    assert!(calls <= 170, "{calls} script calls a frame");
}

#[test]
fn a_window_resized_reflows_the_page_live() {
    let mut app = mount(&scratch("resize-live"));
    long_chats(&app, &["a1"], None);
    open(&mut app, "Fix the build");
    app.frames(30);
    let mut widths = std::collections::BTreeSet::new();
    for i in 1..=20 {
        app.ui.scene.borrow_mut().resize(W - 8. * i as f32, H);
        app.frame();
        widths.insert(app.bounds("#chat-session >> #transcript").width.round() as i64);
    }
    assert_eq!(widths.len(), 20, "the transcript took {widths:?}");
}

#[test]
fn a_divider_bounces_at_a_pane_s_least_and_double_clicked_evens_the_panes() {
    let mut app = mount(&scratch("divider"));
    split_of(&mut app, &["a1", "a3"]);
    open(&mut app, "Fix the build");
    app.frames(30);
    assert_eq!(panes(&mut app), 2);
    let divider = "#split-divider-row:/1";
    let width = |app: &mut TestApp, id: &str| app.bounds(&format!("#split-pane-{id}")).width;
    let light = |app: &mut TestApp| {
        let id = app.find(divider).expect("the divider");
        app.ui.prepare_frame();
        let scene = app.ui.scene.borrow();
        scene.effects(*scene.children(id).first().expect("its light")).opacity
    };
    let (button, m) = (PointerButton::Primary, Modifiers::default());
    let (x, y) = middle(app.bounds(divider));
    app.ui.input.forget_clicks();
    app.ui.dispatch_with_modifiers(InputEvent::PointerMove { x, y }, m);
    app.ui.dispatch_with_modifiers(InputEvent::PointerDown { x, y, button }, m);
    let mut seen = Vec::new();
    for step in 1..=4 {
        app.ui.dispatch_with_modifiers(InputEvent::PointerMove { x: x + 900. * step as f32 / 4., y }, m);
        app.frame();
        seen.push(width(&mut app, "a3"));
    }
    for _ in 0..20 {
        app.frame();
        seen.push(width(&mut app, "a3"));
    }
    let rest = *seen.last().unwrap();
    let least = seen.iter().copied().fold(f32::MAX, f32::min);
    assert!(least < rest - 2. && least >= rest - 5.5, "the pane gave a few points past its least and came back: {seen:?}");
    assert!(light(&mut app) < 0.02, "its light dims, held at the least");
    app.ui.dispatch_with_modifiers(InputEvent::PointerUp { x: x + 900., y, button }, m);
    app.ui.input.forget_clicks();
    app.frames(20);
    assert!(width(&mut app, "a1") > width(&mut app, "a3") + 200., "dragged apart");
    let (x, y) = middle(app.bounds(divider));
    let before = width(&mut app, "a3");
    for _ in 0..2 {
        pointer(&mut app, InputEvent::PointerDown { x, y, button });
        app.ui.dispatch_with_modifiers(InputEvent::PointerUp { x, y, button }, m);
    }
    app.ui.input.forget_clicks();
    let mid = width(&mut app, "a3");
    app.frames(40);
    let (a, b) = (width(&mut app, "a1"), width(&mut app, "a3"));
    assert!(near(a, b), "equal shares again: {a} and {b}");
    assert!(mid > before + 0.5 && mid < b - 0.5, "it eases there: {before} → {mid} → {b}");
}

#[test]
fn a_sidebar_row_and_its_words_follow_the_dragged_edge() {
    let mut app = mount(&scratch("row-width"));
    let row = "#shell-sidebar >> role:button \"Fix the build\"";
    let words = "#shell-sidebar >> role:button \"Fix the build\" >> ~\"Fix the build\"";
    let (row_was, words_right) = (app.bounds(row), app.bounds(words).x);
    drag_sidebar(&mut app, 60., |_| ());
    app.frames(10);
    let (row_now, words_now) = (app.bounds(row), app.bounds(words));
    assert!((row_now.width - row_was.width - 60.).abs() <= 1., "the row {} wide, was {}", row_now.width, row_was.width);
    assert!((words_now.x - words_right).abs() <= 1., "its words start where they did");
    assert!(words_now.x + words_now.width <= row_now.x + row_now.width + 1., "its words {words_now:?} end inside the row {row_now:?}");
}

fn depth_of(app: &mut TestApp, id: &str) -> usize {
    let node = app.target(id).unwrap();
    let scene = app.ui.scene.borrow();
    let (mut depth, mut at) = (0, scene.parent(node));
    while let Some(a) = at {
        depth += 1;
        at = scene.parent(a);
    }
    depth
}

#[test]
fn the_page_stands_about_as_deep_as_v2_s() {
    let t = scratch("depth").join("templates");
    live::sync_zeron(&ui(), &t).unwrap();
    let mut v2 = mount_at(&compose(&t, "zeron-v2").join("shell_fixture.luau"), &scratch("depth-v2"));
    let mut v3 = mount(&scratch("depth-v3"));
    let (two, three) = (depth_of(&mut v2, "#shell-page"), depth_of(&mut v3, "#shell-page"));
    assert!(three <= two + 1, "#shell-page under {three} boxes, v2's under {two}");
}

#[test]
fn v2_s_title_bar_island_shows_over_art_with_the_sidebar_closed() {
    let t = scratch("island").join("templates");
    live::sync_zeron(&ui(), &t).unwrap();
    let mut v2 = mount_at(&compose(&t, "zeron-v2").join("shell_fixture.luau"), &scratch("island-v2"));
    let mut v3 = mount(&scratch("island-v3"));
    for app in [&mut v2, &mut v3] {
        assert!(app.host.run_command("fixture.wallpaper"));
        app.frames(30);
        assert!(app.opacity("#titlebar-island") < 0.01, "the sidebar open: no island");
        assert!(app.host.run_command("shell.toggle_sidebar"));
        app.frames(60);
    }
    assert!(v2.opacity("#titlebar-island") > 0.99, "v2, closed over a new chat's art: its island");
    assert!(v3.opacity("#titlebar-island") < 0.01, "v3 has its top bar: no island");
}

#[test]
fn zeron_v2_closed_sidebar_has_no_sliver_on_new_chat() {
    let root = scratch("v2-sliver");
    let t = root.join("templates");
    live::sync_zeron(&ui(), &t).unwrap();
    let live_dir = compose(&t, live::BUILTIN);
    let storage = root.join("state");
    let mut app = mount_at(&live_dir.join("shell_fixture.luau"), &storage);
    assert!(app.bounds("#shell-sidebar").width > 200.);

    compose(&t, "zeron-v2");
    app.host.reload().expect("v2 didn't load");
    app.frames(30);
    assert!(app.host.run_command("fixture.wallpaper"));
    app.frames(30);
    let drag = app.bounds("#sidebar-drag");
    assert!(near(drag.x, 0.), "v2's open sidebar must sit flush at x=0: {drag:?}");

    assert!(app.host.run_command("shell.toggle_sidebar"));
    app.frames(60);
    let side = app.bounds("#shell-sidebar");
    let page = app.bounds("#shell-page");
    let art = app.bounds("#wallpaper-layer");
    assert!(near(side.width, 0.), "v2's closed sidebar must take 0 width, not a 5pt sliver: {side:?}");
    assert!(near(page.x, 0.) && near(page.width, W), "v2's new-chat page must fill x=0..{W}: {page:?}");
    assert!(near(art.x, 0.) && near(art.width, W), "v2's wallpaper must fill x=0..{W}: {art:?}");

    for w in [1500., 1100.] {
        app.ui.scene.borrow_mut().resize(w, H);
        app.frames(20);
        let page = app.bounds("#shell-page");
        let art = app.bounds("#wallpaper-layer");
        assert!(near(page.x, 0.) && near(page.width, w), "resized to {w}: page {page:?}");
        assert!(near(art.x, 0.) && near(art.width, w), "resized to {w}: wallpaper {art:?}");
    }

    compose(&t, live::BUILTIN);
    app.host.reload().expect("v3 didn't load again");
    app.frames(30);
    assert!(near(app.bounds("#shell-sidebar").width, 0.), "v3's closed sidebar stays 0 wide");
    assert!(app.host.run_command("shell.toggle_sidebar"));
    app.frames(60);
    assert!(near(app.bounds("#sidebar-drag").x, 5.), "v3's reopened sidebar card keeps its 5pt gap");
    assert!(app.error().is_none(), "{:?}", app.error());
}

fn reflow_frames(app: &mut TestApp, mut step: impl FnMut(&mut TestApp, usize), n: usize) -> String {
    let _ = zgx::profile::take();
    let calls = app.calls();
    let mut each = Vec::new();
    for i in 0..n {
        step(app, i);
        each.push(timed(app));
    }
    let per = (app.calls() - calls) / n as u64;
    let most = each.iter().copied().fold(0., f64::max);
    let (p50, p95) = spread(each);
    let phases: Vec<String> = zgx::profile::take()
        .into_iter()
        .filter(|(_, _, t)| !t.is_zero())
        .map(|(p, _, t)| format!("{} {:.0}", p.name(), t.as_secs_f64() * 1e6 / n as f64))
        .collect();
    format!("p50 {p50:.2} p95 {p95:.2} max {most:.2} ms, {per} calls/frame [{}]", phases.join(" "))
}

fn reflow_toggle(app: &mut TestApp) -> String {
    app.wait_until(|app| app.find("~\"Loading \"").is_none());
    app.frames(40);
    reflow_frames(
        app,
        |app, i| {
            if i % 30 == 0 {
                app.click("#titlebar >> role:button \"Panel\"");
            }
        },
        60,
    )
}

fn reflow_drag(app: &mut TestApp) -> String {
    let edge = app.bounds("#shell-sidebar >> \"Resize sidebar\"");
    let (x, y) = (edge.x + edge.width / 2., edge.y + edge.height / 2.);
    let (button, m) = (PointerButton::Primary, Modifiers::default());
    app.ui.dispatch_with_modifiers(InputEvent::PointerMove { x, y }, m);
    app.ui.dispatch_with_modifiers(InputEvent::PointerDown { x, y, button }, m);
    let steps: Vec<i32> = (1..=30).chain((0..30).rev()).collect();
    let out = reflow_frames(app, |app, i| {
        app.ui.dispatch_with_modifiers(InputEvent::PointerMove { x: x + 4. * steps[i] as f32, y }, m);
    }, steps.len());
    app.ui.dispatch_with_modifiers(InputEvent::PointerUp { x, y, button }, m);
    app.ui.input.forget_clicks();
    out
}

fn split_of(app: &mut TestApp, ids: &[&str]) {
    if ids.len() > 1 {
        use zgx_script::Value;
        let kids: Vec<Value> = ids.iter().map(|id| Value::record([("kind", Value::from("leaf")), ("id", Value::from(*id))])).collect();
        let tree = Value::record([("kind", Value::from("row")), ("children", Value::List(zgx_script::List::from(kids)))]);
        app.host.set_state("screens/shell/split.luau::inset_split_trees", Value::List(zgx_script::List::from(vec![tree]))).unwrap();
    }
}

#[test]
#[ignore = "a measurement: ZGX_PROFILE=1 cargo test --release --bin zeron-zgx live_reflow_measured -- --ignored --nocapture"]
fn live_reflow_measured() {
    const IDS: [&str; 6] = ["a1", "a2", "a3", "b1", "b2", "m1"];
    let root = scratch("reflow");
    let t = root.join("templates");
    let from = std::env::var("COSTS_UI").map(PathBuf::from).unwrap_or_else(|_| ui());
    let only = std::env::var("REFLOW_ONLY").ok();
    live::sync_zeron(&from, &t).unwrap();
    for (label, id) in [("v2", "zeron-v2"), ("v3", live::BUILTIN)] {
        if only.as_deref().is_some_and(|o| o != label) {
            continue;
        }
        let at = root.join(format!("live-{label}"));
        let _ = std::fs::remove_dir_all(&at);
        std::fs::rename(compose(&t, id), &at).unwrap();
        let fixture = at.join("shell_fixture.luau");
        let mut say = |what: String| eprintln!("REFLOW {label} {what}");
        let mut app = mount_visuals(&fixture, &scratch(&format!("rv-{label}")), 1500.);
        open(&mut app, "Fix the build");
        reply_of_visuals(&app, &[("a1", true)]);
        say(format!("toggle, visuals: {}", reflow_toggle(&mut app)));
        say(format!("drag, visuals: {}", reflow_drag(&mut app)));
        let mut app = mount_at(&fixture, &scratch(&format!("rl-{label}")));
        app.ui.scene.borrow_mut().resize(1600., 1000.);
        assert!(app.host.run_command("many"));
        app.frames(30);
        long_chats(&app, &IDS, None);
        open(&mut app, "Fix the build");
        app.frames(60);
        say(format!("toggle, long chat: {}", reflow_toggle(&mut app)));
        for n in if label == "v2" { vec![1] } else { vec![1, 2, 4, 6] } {
            let mut app = mount_at(&fixture, &scratch(&format!("rd-{label}-{n}")));
            app.ui.scene.borrow_mut().resize(1600., 1000.);
            assert!(app.host.run_command("many"));
            app.frames(30);
            long_chats(&app, &IDS, None);
            split_of(&mut app, &IDS[..n]);
            open(&mut app, "Fix the build");
            app.frames(60);
            let shown = panes(&mut app).max(1);
            say(format!("drag, {shown} pane(s): {}", reflow_drag(&mut app)));
            say(format!("toggle, {shown} pane(s): {}", reflow_toggle(&mut app)));
        }
    }
}

#[cfg(feature = "layout_probe")]
#[test]
#[ignore = "a diagnosis: needs the probed zgx above"]
fn live_reflow_traced() {
    use std::collections::{BTreeMap, HashMap};
    use zgx::scene::{NodeId, Scene};
    const IDS: [&str; 6] = ["a1", "a2", "a3", "b1", "b2", "m1"];
    let case = std::env::var("REFLOW_CASE").unwrap_or_else(|_| "panes6".into());
    let fixture = if std::env::var_os("REFLOW_V2").is_some() {
        let t = scratch("trace-v2").join("templates");
        live::sync_zeron(&ui(), &t).unwrap();
        compose(&t, "zeron-v2").join("shell_fixture.luau")
    } else {
        ui().join("shell_fixture.luau")
    };
    let panes: usize = case.strip_prefix("panes").and_then(|n| n.parse().ok()).unwrap_or(1);
    let mut app = if case == "visuals" {
        let mut app = mount_visuals(&fixture, &scratch("trace-v"), 1500.);
        open(&mut app, "Fix the build");
        reply_of_visuals(&app, &[("a1", true)]);
        app.wait_until(|app| app.find("~\"Loading \"").is_none());
        app
    } else {
        let mut app = mount_at(&fixture, &scratch("trace-p"));
        app.ui.scene.borrow_mut().resize(1600., 1000.);
        assert!(app.host.run_command("many"));
        app.frames(30);
        long_chats(&app, &IDS, None);
        split_of(&mut app, &IDS[..panes]);
        open(&mut app, "Fix the build");
        app
    };
    app.frames(60);
    let toggling = case == "toggle";
    let edge = app.bounds("#shell-sidebar >> \"Resize sidebar\"");
    let (x, y) = (edge.x + edge.width / 2., edge.y + edge.height / 2.);
    let (button, m) = (PointerButton::Primary, Modifiers::default());
    if toggling {
        app.click("#titlebar >> role:button \"Panel\"");
        app.frames(6);
    } else {
        app.ui.dispatch_with_modifiers(InputEvent::PointerMove { x, y }, m);
        app.ui.dispatch_with_modifiers(InputEvent::PointerDown { x, y, button }, m);
        for step in 1..=8 {
            app.ui.dispatch_with_modifiers(InputEvent::PointerMove { x: x + 4. * step as f32, y }, m);
            app.frame();
        }
    }
    zgx::trace::set_enabled(true);
    let _ = (zgx::trace::take_probe(), zgx::trace::take_probe_log());
    if !toggling {
        app.ui.dispatch_with_modifiers(InputEvent::PointerMove { x: x + 40., y }, m);
    }
    app.frame();
    let (measures, log) = (zgx::trace::take_probe(), zgx::trace::take_probe_log());
    zgx::trace::set_enabled(false);
    let (calls, log): (Vec<_>, Vec<_>) = log.into_iter().partition(|l| l.0 == u32::MAX - 1);
    let mut by_line: BTreeMap<&str, (u32, u64)> = BTreeMap::new();
    for (_, us, at) in &calls {
        let e = by_line.entry(at).or_default();
        e.0 += 1;
        e.1 += us;
    }
    let mut by_line: Vec<_> = by_line.into_iter().collect();
    by_line.sort_by_key(|(_, (_, us))| std::cmp::Reverse(*us));
    eprintln!("CALLS {} script calls, {} us", calls.len(), calls.iter().map(|c| c.1).sum::<u64>());
    for (at, (n, us)) in by_line.iter().take(20) {
        eprintln!("CALL {n}x {us} us {at}");
    }
    let all = zgx_script::driver::TreeOptions { depth: None, budget: usize::MAX, all: true };
    let lines = zgx_script::driver::tree_lines_text(&zgx_script::driver::tree_lines(&app.ui, &app.handle, None, &all).0, 0);
    let names: HashMap<u32, String> = lines
        .lines()
        .filter_map(|l| {
            let l = l.trim_start();
            let n: u32 = l.strip_prefix('@')?.split_whitespace().next()?.parse().ok()?;
            Some((n, l.split_whitespace().take(2).collect::<Vec<_>>().join(" ")))
        })
        .collect();
    let list = app.target(if panes > 1 { "#split-pane-a1 >> #transcript" } else { "#chat-session >> #transcript" }).unwrap();
    let scene = app.ui.scene.borrow();
    fn walk(s: &Scene, n: NodeId, out: &mut HashMap<u32, NodeId>) {
        out.insert(n.number(), n);
        for c in s.children(n) {
            walk(s, *c, out);
        }
    }
    let mut nodes = HashMap::new();
    walk(&scene, scene.root(), &mut nodes);
    let owner = |n: u32| -> String {
        let mut at = nodes.get(&n).copied();
        while let Some(a) = at {
            if let Some(name) = names.get(&a.number()) {
                return name.clone();
            }
            at = scene.parent(a);
        }
        "?".into()
    };
    let mut passes: BTreeMap<u64, Vec<&(u32, u64, String)>> = BTreeMap::new();
    for l in &log {
        passes.entry(l.1).or_default().push(l);
    }
    eprintln!("PASSES {}", passes.len());
    for (pass, ls) in &passes {
        let started = ls.iter().find(|l| l.0 == u32::MAX).map_or("", |l| l.2.as_str());
        let mut owners: BTreeMap<String, usize> = BTreeMap::new();
        for l in ls.iter().filter(|l| l.0 != u32::MAX) {
            *owners.entry(owner(l.0)).or_default() += 1;
        }
        let mut owners: Vec<_> = owners.into_iter().collect();
        owners.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        eprintln!("PASS {pass}: {} measures; {started}", ls.len() - 1);
        eprintln!("     {}", owners.iter().take(8).map(|(o, n)| format!("{n} {o}")).collect::<Vec<_>>().join(" | "));
    }
    let total: u32 = measures.values().map(|v| v.0).sum();
    eprintln!("MEASURES {} nodes, {total} measures, {:.0} us of their own", measures.len(), measures.values().map(|v| v.1).sum::<f32>());
    let mut chain = Vec::new();
    let mut at = Some(list);
    while let Some(a) = at {
        chain.push(a);
        at = scene.parent(a);
    }
    for a in chain.iter().rev() {
        let kind: String = format!("{:?}", scene.kind(*a)).chars().take(22).collect();
        let s = scene.style(*a);
        eprintln!("CHAIN {:>4} @{} {kind} grow={} abs={} {}", measures.get(&a.number()).map_or(0, |v| v.0), a.number(), s.flex_grow, s.absolute, names.get(&a.number()).map_or("", |n| n.as_str()));
    }
}

#[test]
#[ignore = "a diagnosis: cargo test --release --bin zeron-zgx measures_per_width_change -- --ignored --nocapture"]
fn measures_per_width_change() {
    let dir = scratch("measures");
    let para = "A paragraph long enough to wrap over a few lines at any of these widths, so its text lays out as a real reply's does, with more after it.";
    let shapes: [(&str, &str); 14] = [
        ("row > column(grow, basis 0)", "ui.row { w_full = true, ui.column { grow = 1, basis = 0, {TEXTS} } }"),
        ("row > column(grow, basis 0, min_w 0)", "ui.row { w_full = true, ui.column { grow = 1, basis = 0, min_w = 0, {TEXTS} } }"),
        ("absolute left, w 100% > column", "ui.div { w_full = true, h_full = true, ui.column { absolute = true, left = 0, top = 0, w = \"100%\", {TEXTS} } }"),
        ("2 rows > column(grow)", "ui.row { w_full = true, ui.column { grow = 1, ui.row { ui.column { grow = 1, {TEXTS} } } } }"),
        ("3 rows > column(grow)", "ui.row { w_full = true, ui.column { grow = 1, ui.row { ui.column { grow = 1, ui.row { ui.column { grow = 1, {TEXTS} } } } } } }"),
        ("absolute in absolute", "ui.div { w_full = true, h_full = true, ui.div { absolute = true, left = 0, right = 0, top = 0, bottom = 0, ui.column { absolute = true, left = 0, right = 0, top = 0, {TEXTS} } } }"),
        ("row > column(w = 50%)", "ui.row { w_full = true, ui.column { w = \"50%\", {TEXTS} } }"),
        ("column of texts", "ui.column { w_full = true, {TEXTS} }"),
        ("column > column(p)", "ui.column { w_full = true, ui.column { p = 12, gap = 8, {TEXTS} } }"),
        ("row > column(grow)", "ui.row { w_full = true, ui.column { grow = 1, {TEXTS} } }"),
        ("row > column(grow, min_w 0)", "ui.row { w_full = true, ui.column { grow = 1, min_w = 0, {TEXTS} } }"),
        ("4 nested columns(p)", "ui.column { w_full = true, ui.column { p = 4, ui.column { p = 4, ui.column { p = 4, {TEXTS} } } } }"),
        ("each text in a row > column(grow)", "ui.column { w_full = true, {ROWTEXTS} }"),
        ("absolute left/right > column", "ui.div { w_full = true, h_full = true, ui.column { absolute = true, left = 0, right = 0, top = 0, {TEXTS} } }"),
    ];
    for (at, (label, shape)) in shapes.into_iter().enumerate() {
        let texts: Vec<String> = (0..40).map(|_| format!("ui.text {{ wrap = true, \"{para}\" }}")).collect();
        let rowtexts: Vec<String> = (0..40).map(|_| format!("ui.row {{ ui.column {{ grow = 1, ui.text {{ wrap = true, \"{para}\" }} }} }}")).collect();
        let body = shape.replace("{TEXTS}", &texts.join(", ")).replace("{ROWTEXTS}", &rowtexts.join(", "));
        let file = dir.join(format!("m{at}.luau"));
        std::fs::write(&file, format!("return {body}\n")).unwrap();
        let app = TestApp::new({
            let file = file.clone();
            move |runtime| ScriptHost::new(runtime, file)
        });
        app.ui.scene.borrow_mut().resize(900., 4000.);
        app.frames(5);
        let nodes = {
            let scene = app.ui.scene.borrow();
            fn walk(s: &zgx::scene::Scene, n: zgx::scene::NodeId) -> usize {
                1 + s.children(n).iter().map(|c| walk(s, *c)).sum::<usize>()
            }
            walk(&scene, scene.root())
        };
        zgx::trace::set_kept(64);
        zgx::trace::set_enabled(true);
        let t = std::time::Instant::now();
        for i in 0..20 {
            app.ui.scene.borrow_mut().resize(900. - 3. * i as f32, 4000.);
            app.frame();
        }
        let ms = t.elapsed().as_secs_f64() * 1000. / 20.;
        let frames = zgx::trace::frames(20);
        zgx::trace::set_enabled(false);
        let measured: u32 = frames.iter().map(|f| f.layout.measured).sum::<u32>() / frames.len().max(1) as u32;
        eprintln!("MEASURES {label}: {nodes} nodes, {measured} measures a frame ({:.1} per node), {ms:.2} ms a frame", measured as f64 / nodes as f64);
    }
}

#[cfg(feature = "layout_probe")]
#[test]
#[ignore = "a diagnosis: needs the probed zgx (live_reflow_traced says how)"]
fn passes_per_text_input() {
    let dir = scratch("passes");
    for n in [0usize, 1, 2, 4, 8] {
        let pane = "ui.column { grow = 1, basis = 0, min_w = 0, ui.column { grow = 1, min_h = 0, ui.text { wrap = true, \"Some words that wrap in the pane above its input, as a real one's would do.\" } }, ui.textarea { w_full = true, value = ui.state(\"v\", \"\") } }";
        let panes: Vec<&str> = (0..n.max(1)).map(|_| if n == 0 { "ui.column { grow = 1, basis = 0, min_w = 0 }" } else { pane }).collect();
        let file = dir.join(format!("p{n}.luau"));
        std::fs::write(&file, format!("return ui.row {{ w_full = true, h_full = true, {} }}\n", panes.join(", "))).unwrap();
        let app = TestApp::new({
            let file = file.clone();
            move |runtime| ScriptHost::new(runtime, file)
        });
        app.ui.scene.borrow_mut().resize(1400., 900.);
        app.frames(5);
        zgx::trace::set_kept(64);
        zgx::trace::set_enabled(true);
        let _ = zgx::trace::take_probe_log();
        let t = std::time::Instant::now();
        for i in 0..20 {
            app.ui.scene.borrow_mut().resize(1400. - 6. * i as f32, 900.);
            app.frame();
        }
        let ms = t.elapsed().as_secs_f64() * 1000. / 20.;
        let log = zgx::trace::take_probe_log();
        zgx::trace::set_enabled(false);
        let passes: std::collections::BTreeSet<u64> = log.iter().map(|l| l.1).collect();
        let measures = log.iter().filter(|l| l.0 != u32::MAX).count();
        eprintln!("INPUTS {n}: {:.1} layout passes a frame, {} measures a frame, {ms:.3} ms a frame", passes.len() as f64 / 20., measures / 20);
    }
}

#[test]
fn cielon_horizon_captain_looks_up_once_for_a_live_approval() {
    let (mut app, mut now) = horizon_navigators("horizon-portrait-approval");
    now["children"]["nav1"] = serde_json::json!([{
        "id":"test-worker","parent":"nav1","title":"Run checks","status":"working"
    }]);
    app.host.set_state("sessions", crate::plugins::json_value(&now)).unwrap();
    app.click("#mission-card-nav1");
    app.frames(40);
    let pose = |app: &mut TestApp| {
        let hub = app.target("#horizon-obs-captain").unwrap();
        let scene = app.ui.scene.borrow();
        let mut pose = None;
        scene.walk(hub, |item| {
            if let Some(layer) = scene.layer_shader(item.id).filter(|l| l.shader.is_some()) {
                pose = Some(layer.uniforms.params[1]);
            }
            true
        });
        pose.expect("custom portrait layer")
    };
    let asks = serde_json::json!({"test-worker": "approval"});
    let empty = serde_json::json!({});
    assert_eq!(pose(&mut app), [0.; 4]);
    app.host.set_state("chat.asks", crate::plugins::json_value(&asks)).unwrap();
    app.frames(13);
    assert!(pose(&mut app)[2] > 0.3, "react to the first approval");
    app.frames(78);
    now["chats"][0]["updated"] = 4.into();
    app.host.set_state("sessions", crate::plugins::json_value(&now)).unwrap();
    app.frames(12);
    assert_eq!(pose(&mut app), [0.; 4], "feed refresh must not replay the look");
    app.host.set_state("chat.asks", crate::plugins::json_value(&empty)).unwrap();
    app.frames(5);
    app.host.set_state("chat.asks", crate::plugins::json_value(&asks)).unwrap();
    app.frames(13);
    assert!(pose(&mut app)[2] > 0.3);
    app.host.set_state("motion_reduce", true.into()).unwrap();
    app.frames(2);
    assert_eq!(pose(&mut app), [0.; 4], "Reduce Motion interrupts an active gesture");
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn cielon_horizon_portrait_activity_stops_when_motion_is_minimal() {
    let (mut app, _) = horizon_navigators("horizon-portrait-idle");
    app.host.set_state("horizon_motion_style", "expressive".into()).unwrap();
    app.click("#mission-card-nav1");
    app.frames(70);
    let hub = app.target("#horizon-obs-captain").unwrap();
    let pose = |app: &TestApp| {
        let scene = app.ui.scene.borrow();
        let mut pose = None;
        scene.walk(hub, |item| {
            if let Some(layer) = scene.layer_shader(item.id).filter(|l| l.shader.is_some()) {
                pose = Some(layer.uniforms.params[1]);
            }
            true
        });
        pose.expect("custom portrait layer")
    };
    let blink = (0..360).any(|_| {
        app.frame();
        pose(&app)[0] > 0.6
    });
    assert!(blink, "a visible idle Navigator should blink");
    app.frames(15);
    assert!(pose(&app)[1].abs() > 0.01, "a small head turn follows the blink");
    app.host.set_state("horizon_motion_style", "minimal".into()).unwrap();
    app.frames(3);
    assert_eq!(pose(&app), [0.; 4]);
    app.frames(180);
    assert_eq!(pose(&app), [0.; 4]);
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn cielon_horizon_mission_motion_tracks_real_handoffs_and_completion() {
    let root = scratch("horizon-mission-motion");
    let t = root.join("templates");
    live::sync_zeron(&ui(), &t).unwrap();
    let mut app = mount_at(&compose(&t, "cielon-horizon").join("shell_fixture.luau"), &root.join("state"));
    assert!(app.host.run_command("navigator_chats"));
    app.click("#mission-dock-home");
    app.frames(30);
    app.click("#mission-card-nav1");
    app.frames(80);
    let chart = app.target("#horizon-chart").unwrap();
    let clock = |app: &TestApp| app.ui.scene.borrow().shader_uniforms(chart).time;
    let radius = |app: &TestApp| app.ui.scene.borrow().shader_uniforms(chart).params[2][0];
    let board = |app: &mut TestApp, id: &str, mission: &str, first: &str, second: &str| {
        let session = serde_json::json!({
            "id": "nav1", "kind": "navigator", "state": "ready", "title": "Build",
            "mission": {
                "missionId": id, "status": mission, "tasks": [
                    { "id": "a", "title": "Build", "workerChatId": "build", "status": first },
                    { "id": "b", "title": "Test", "workerChatId": "test", "status": second, "dependsOn": ["a"] }
                ]
            }
        });
        app.host.set_state("chat.session", zgx_script::Value::from_json(&session.to_string()).unwrap()).unwrap();
        app.frames(10);
    };
    board(&mut app, "m", "active", "running", "planned");
    assert_eq!(clock(&app), 0., "no handoff on initial snapshot");
    board(&mut app, "m", "active", "landed", "running");
    // The live worker now occupies the first seat. The completed one moved to the second.
    assert!(clock(&app) > 2. && clock(&app) < 3., "pulse follows the new seat order: {}", clock(&app));
    app.frames(44);
    let settled = clock(&app);
    board(&mut app, "m", "active", "landed", "running");
    assert_eq!(clock(&app), settled, "repeated snapshot must not replay a handoff");
    let rest = radius(&app);
    board(&mut app, "m", "completed", "landed", "landed");
    assert!(clock(&app) > 65. && clock(&app) < 66., "the mission completed");
    assert!(radius(&app) < rest, "the workers converge");
    app.frames(70);
    assert_eq!(radius(&app), rest);
    board(&mut app, "n", "active", "running", "planned");
    board(&mut app, "n", "active", "failed", "running");
    assert_eq!(clock(&app), 0., "failed dependencies cannot signal a successful handoff");
    board(&mut app, "n", "stopped", "failed", "cancelled");
    assert_eq!(clock(&app), 0., "a stopped mission is not a success");
    board(&mut app, "o", "active", "landed", "running");
    board(&mut app, "o", "completed", "landed", "landed");
    assert!(radius(&app) < rest);
    app.host.set_state("horizon_motion_style", "minimal".into()).unwrap();
    app.frames(3);
    assert_eq!(clock(&app), 0., "switching to Minimal stops a running effect");
    assert_eq!(radius(&app), rest);
    app.host.set_state("horizon_motion_style", "expressive".into()).unwrap();
    app.frames(10);
    assert_eq!(clock(&app), 0., "restoring motion must not replay a completion");
    app.host.set_state("motion_reduce", true.into()).unwrap();
    board(&mut app, "p", "active", "running", "planned");
    board(&mut app, "p", "active", "landed", "running");
    board(&mut app, "p", "completed", "landed", "landed");
    assert_eq!(clock(&app), 0.);
    assert_eq!(radius(&app), rest);
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn cielon_horizon_palette_and_drawer_follow_motion_preferences() {
    let root = scratch("horizon-interface-motion");
    let t = root.join("templates");
    live::sync_zeron(&ui(), &t).unwrap();
    let mut app = mount_at(&compose(&t, "cielon-horizon").join("shell_fixture.luau"), &root.join("state"));
    assert!(app.host.run_command("shell.palette"));
    app.frames(2);
    assert!(app.error().is_none(), "{:?}", app.error());
    let palette = app.find("#command-palette").unwrap();
    let opening = app.ui.scene.borrow().transformed_bounds(palette);
    app.frames(36);
    let settled = app.ui.scene.borrow().transformed_bounds(palette);
    assert!(opening.width < settled.width, "palette did not settle: {opening:?} -> {settled:?}");
    app.keys("Escape");
    app.frames(22);
    assert!(app.find("#horizon-palette-backdrop").is_none());
    assert!(app.host.run_command("shell.toggle_sidebar"));
    app.frames(3);
    let opening = app.opacity("#horizon-sidebar-drawer");
    assert!(opening > 0. && opening < 1.);
    assert!(app.host.run_command("shell.toggle_sidebar"));
    app.frames(25);
    assert_eq!(app.opacity("#horizon-sidebar-drawer"), 0.);
    app.host.set_state("motion_reduce", true.into()).unwrap();
    assert!(app.host.run_command("shell.toggle_sidebar"));
    app.frames(2);
    assert_eq!(app.opacity("#horizon-sidebar-drawer"), 1.);
    assert!(app.host.run_command("shell.palette"));
    app.frames(2);
    assert!(app.find("#horizon-palette-backdrop").is_none());
    assert_eq!(app.opacity("#command-palette"), 1.);
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn cielon_horizon_only_new_replies_settle() {
    use zgx_script::Value;
    let root = scratch("horizon-message-motion");
    let t = root.join("templates");
    live::sync_zeron(&ui(), &t).unwrap();
    let mut app = mount_at(&compose(&t, "cielon-horizon").join("shell_fixture.luau"), &root.join("state"));
    let session = r#"{"id":"a1","state":"ready","title":"Test","harness":"claude-code","device":"mac","project":"atlas"}"#;
    app.host.shared("chat.session", Value::Nil).set(Value::from_json(session).unwrap());
    assert!(app.host.run_command("shell.session_1"));
    let messages = app.host.shared("chat.messages", Value::Nil);
    let publish = |text: Option<&str>| {
        let mut rows = vec![serde_json::json!({"id":"u1","role":"user","text":"Summarize"})];
        if let Some(text) = text {
            rows.push(serde_json::json!({"id":"r1","role":"assistant","text":text}));
        }
        messages.set(Value::from_json(&serde_json::to_string(&rows).unwrap()).unwrap());
    };
    publish(None);
    app.frames(40);
    publish(Some("Report"));
    app.frames(2);
    assert!(app.error().is_none(), "{:?}", app.error());
    let reply = app.target("#transcript >> .message-assistant").unwrap();
    let inner = app.ui.scene.borrow().parent(reply).unwrap();
    let start = app.ui.scene.borrow().effects(inner).opacity;
    assert!(start > 0. && start < 1., "no arrival fade: {start}");
    app.frames(24);
    let at_rest = app.ui.scene.borrow().effects(inner).opacity;
    assert_eq!(at_rest, 1.);
    publish(Some("Report updated"));
    app.frames(2);
    assert_eq!(app.ui.scene.borrow().effects(inner).opacity, 1.);
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn cielon_horizon_motion_transfers_the_selected_card_to_the_hub() {
    let (mut app, _) = horizon_navigators("mission-flight");
    let start = app.bounds("#mission-card-portrait-nav1");
    app.click("#mission-card-nav1");
    app.frames(2);
    assert!(app.error().is_none(), "{:?}", app.error());
    let portrait = app.target("#horizon-hub-portrait").unwrap();
    let flight = app.target("#horizon-flight").unwrap();
    let entering = app.ui.scene.borrow().transformed_bounds(flight);
    app.frames(38);
    assert!(app.find("#horizon-flight").is_none());
    let settled = app.ui.scene.borrow().transformed_bounds(portrait);
    let gap = |a: Rect, b: Rect| (middle(a).0 - middle(b).0).hypot(middle(a).1 - middle(b).1);
    assert!(gap(entering, start) < gap(settled, start) * 0.75, "start {start:?}, entering {entering:?}, settled {settled:?}");
    app.click("#mission-dock-home");
    app.frames(2);
    let back = app.target("#mission-card-portrait-nav1").unwrap();
    let returning = app.target("#horizon-flight").unwrap();
    let leaving = app.ui.scene.borrow().transformed_bounds(returning);
    assert!(gap(leaving, settled) < gap(settled, start) * 0.75, "reverse {leaving:?}, settled {settled:?}");
    app.frames(28);
    assert!(gap(app.ui.scene.borrow().transformed_bounds(back), start) < 1.);

    // Reversing before landing should pick up the visible portrait in flight.
    app.click("#mission-card-nav1");
    app.frames(5);
    let mid = app.target("#horizon-flight").unwrap();
    let before = app.ui.scene.borrow().transformed_bounds(mid);
    app.click("#mission-dock-home");
    app.frames(1);
    let mid = app.target("#horizon-flight").unwrap();
    let after = app.ui.scene.borrow().transformed_bounds(mid);
    assert!(gap(before, after) < gap(start, settled) * 0.2, "interrupted {before:?}, resumed {after:?}");
    app.frames(28);
    assert!(app.find("#horizon-flight").is_none());
    assert!(app.host.run_command("horizon.design"));
    app.frames(25);
    app.click("#mission-motion >> \"Minimal\"");
    app.click("#mission-apply");
    app.frames(25);
    assert_eq!(state_of(&app, "horizon_motion_style"), "minimal".into());
    app.click("#mission-card-nav1");
    app.frames(2);
    let hub = app.target("#horizon-hub-portrait").unwrap();
    assert!(app.find("#horizon-flight").is_none());
    let initial = app.ui.scene.borrow().transformed_bounds(hub);
    app.frames(30);
    assert_eq!(initial, app.ui.scene.borrow().transformed_bounds(hub));
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn cielon_horizon_motion_swipes_one_navigator_and_keeps_drafts_local() {
    let (mut app, _) = horizon_navigators("mission-travel");
    app.click("#mission-card-nav1");
    app.frames(30);
    app.click("#horizon-obs-captain");
    app.frames(12);
    assert_eq!(app.text("#horizon-obs-target"), "Nova");
    app.fill("#horizon-obs-input", "Check my build");
    app.click("#horizon-obs-mission-pill");
    let (x, y) = middle(app.bounds("#horizon-chart"));
    let scroll = |app: &mut TestApp, dx| {
        pointer(app, InputEvent::Scroll { x, y, delta_x: dx, delta_y: 0. });
    };
    scroll(&mut app, 19.);
    assert_eq!(app.text("#horizon-obs-captain"), "Nova");
    scroll(&mut app, 32.);
    assert_eq!(app.text("#horizon-obs-captain"), "Sage");
    assert!(app.opacity("#horizon-chart") < 1.);
    for n in [42., 35., 21., 12., 6., 3.] {
        scroll(&mut app, n);
    }
    app.frames(30);
    assert_eq!(app.text("#horizon-obs-captain"), "Sage", "ignore momentum");
    assert_eq!(app.text("#horizon-obs-target"), "Sage");
    app.fill("#horizon-obs-input", "Review fixes");
    app.click("#horizon-obs-mission-pill");
    app.keys("alt+ArrowLeft");
    app.frames(30);
    assert_eq!(app.text("#horizon-obs-captain"), "Nova");
    assert_eq!(app.text("#horizon-obs-target"), "Nova");
    app.click("#horizon-obs-send");
    app.frames(10);
    let sent: serde_json::Value = serde_json::from_str(&state_of(&app, "fixture_sent").to_json()).unwrap();
    assert_eq!(sent[0]["session"], "nav1");
    assert_eq!(sent[0]["text"], "Check my build");
    assert!(app.error().is_none(), "{:?}", app.error());
}

#[test]
fn cielon_horizon_motion_prompt_expands_from_the_dock() {
    let (mut app, _) = horizon_navigators("mission-prompt");
    app.click("#mission-dock-new");
    app.frames(2);
    let prompt = app.target("#chat-composer").unwrap();
    let opening = app.ui.scene.borrow().transformed_bounds(prompt);
    app.frames(30);
    let ready = app.ui.scene.borrow().transformed_bounds(prompt);
    assert!(opening.width < ready.width * 0.9 && middle(opening).1 > middle(ready).1, "opening {opening:?}, ready {ready:?}");
    app.click("#mission-dock-home");
    app.host.set_state("motion_reduce", true.into()).unwrap();
    app.frames(25);
    app.click("#mission-dock-new");
    app.frames(2);
    let prompt = app.target("#chat-composer").unwrap();
    assert_eq!(app.ui.scene.borrow().transformed_bounds(prompt), ready);
    assert!(app.error().is_none(), "{:?}", app.error());
}
