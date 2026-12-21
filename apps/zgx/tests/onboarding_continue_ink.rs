use std::path::PathBuf;

use zgx::scene::{Color, NodeId, NodeKind};
use zgx::theme::{ColorToken, tok, token};
use zgx_script::{ScriptHost, testing::TestApp};

fn ui_dir() -> PathBuf {
    std::env::var_os("ZERON_ZGX_TEST_UI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui"))
}

fn ink(app: &TestApp, node: NodeId) -> Option<Color> {
    let scene = app.ui.scene.borrow();
    let mut stack = vec![node];
    while let Some(id) = stack.pop() {
        if let NodeKind::Text { color, .. } = scene.kind(id) {
            return Some(*color);
        }
        stack.extend(scene.children(id).iter().rev().copied());
    }
    None
}

fn words(app: &mut TestApp, selector: &str) -> Option<Color> {
    let node = app
        .find(selector)
        .unwrap_or_else(|| panic!("no {selector}:\n{}", app.tree()));
    ink(app, node)
}

#[test]
fn the_footer_wears_each_schemes_ink() {
    let mut app = TestApp::new(|runtime| {
        let host = ScriptHost::new(runtime, ui_dir().join("app.luau"));
        host.shared("onboarding.start", "appearance");
        host.shared("onboarding.arrived", true);
        host.action("appearance", |_| {});
        host
    });
    app.ui.scene.borrow_mut().resize(1205., 705.);
    app.frames(30);
    assert_eq!(app.error(), None, "setup failed to load");
    for scheme in ["Light", "Dark", "Light", "System", "Dark", "Light"] {
        app.click(&format!("role:radio \"{scheme}\""));
        app.frames(30);
        let theme = app.ui.theme().root().clone();
        assert_eq!(
            words(&mut app, "#appearance-continue"),
            Some(theme.color_untracked(ColorToken(token("zeron.window")))),
            "after {scheme}: Continue's inverted pill words in the scheme's zeron.window"
        );
        assert_eq!(
            words(&mut app, "\"Make it yours\""),
            Some(theme.color_untracked(tok::TEXT_PRIMARY)),
            "after {scheme}: heading words in the scheme's text.primary"
        );
        assert_eq!(
            words(&mut app, "#ando-header-context"),
            Some(theme.color_untracked(tok::TEXT_SECONDARY)),
            "after {scheme}: header words at rest in the scheme's text.secondary"
        );
    }
}
