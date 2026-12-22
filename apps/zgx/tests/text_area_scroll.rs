use std::path::PathBuf;

use zgx::input::{InputEvent, Key, Modifiers};
use zgx::scene::Rect;
use zgx_script::{ScriptHost, Value, testing::TestApp};

fn ui_dir() -> PathBuf {
    std::env::var_os("ZERON_ZGX_TEST_UI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui"))
}

fn mount() -> TestApp {
    let app = TestApp::new(|runtime| {
        ScriptHost::new(runtime, ui_dir().join("text_area_scroll_fixture.luau"))
    });
    app.ui.scene.borrow_mut().resize(800., 700.);
    app.frames(20);
    assert_eq!(app.error(), None, "text_area_scroll_fixture failed to mount");
    app
}

#[derive(Clone, Copy, Debug)]
struct TextAreaFrame {
    field: Rect,
    scroll_y: f32,
    line_top_full: f32,
    line_top_visible: Option<f32>,
    line_height_full: f32,
    line_height_visible: f32,
    caret_full: Rect,
    caret_visible: Option<Rect>,
}

fn inspect_textarea(app: &mut TestApp, wrap_selector: &str) -> TextAreaFrame {
    let sel = format!("{wrap_selector} >> role:textbox");
    let field = app
        .find(&sel)
        .unwrap_or_else(|| panic!("missing textbox for {wrap_selector}"));
    let editor = app.ui.editor_within(field).expect("editor handle");
    let scroll_y = editor.scroll_offset().1;
    let scene = app.ui.scene.borrow();
    let field_rect = scene.transformed_bounds(field);
    let caret_full = scene.transformed_bounds(editor.caret);
    let caret_visible = scene.visible_bounds(editor.caret);
    let mut stack = vec![editor.node];
    let mut top_line: Option<(Rect, Option<Rect>)> = None;
    while let Some(id) = stack.pop() {
        let has_text = match scene.kind(id) {
            zgx::scene::NodeKind::Text { text, .. } => !text.is_empty(),
            zgx::scene::NodeKind::RichText { text } => !text.text().is_empty(),
            _ => false,
        };
        if has_text {
            let full = scene.transformed_bounds(id);
            let vis = scene.visible_bounds(id);
            if top_line.is_none_or(|(best, _)| full.y < best.y) {
                top_line = Some((full, vis));
            }
        }
        stack.extend_from_slice(scene.children(id));
    }
    let (full, vis) = top_line.expect("non-empty rendered text inside TextArea");
    TextAreaFrame {
        field: field_rect,
        scroll_y,
        line_top_full: full.y,
        line_top_visible: vis.map(|r| r.y),
        line_height_full: full.height,
        line_height_visible: vis.map_or(0., |r| r.height),
        caret_full,
        caret_visible,
    }
}

fn assert_top_visible(frame: TextAreaFrame, context: &str) {
    assert!(
        frame.scroll_y <= 0.05,
        "{context}: line 1 scrolled off top by {}px: {frame:?}",
        frame.scroll_y
    );
    let vis_y = frame
        .line_top_visible
        .unwrap_or_else(|| panic!("{context}: line 1 completely clipped: {frame:?}"));
    assert!(
        (vis_y - frame.line_top_full).abs() <= 0.5,
        "{context}: top of line 1 clipped by {}px: {frame:?}",
        vis_y - frame.line_top_full
    );
    let first_line = frame.line_height_full.min(20.0);
    assert!(
        frame.line_height_visible >= first_line - 0.5,
        "{context}: line 1 clipped vertically ({} of {}): {frame:?}",
        frame.line_height_visible,
        first_line
    );
}

fn assert_caret_visible(frame: TextAreaFrame, context: &str) {
    let vis = frame
        .caret_visible
        .unwrap_or_else(|| panic!("{context}: caret completely clipped: {frame:?}"));
    assert!(
        (vis.y - frame.caret_full.y).abs() <= 0.5,
        "{context}: caret top clipped by {}px: {frame:?}",
        vis.y - frame.caret_full.y
    );
    assert!(
        vis.height >= frame.caret_full.height - 0.5,
        "{context}: caret bottom clipped ({} of {}): {frame:?}",
        vis.height,
        frame.caret_full.height
    );
}

fn press_key(app: &mut TestApp, key: Key, modifiers: Modifiers) {
    app.ui.dispatch_with_modifiers(
        InputEvent::KeyDown { key: key.clone(), modifiers, repeat: false },
        modifiers,
    );
    app.ui.dispatch_with_modifiers(
        InputEvent::KeyUp { key, modifiers },
        modifiers,
    );
    app.settle();
}

fn type_text(app: &mut TestApp, text: &str) {
    app.ui.dispatch(InputEvent::Text(text.into()));
    app.settle();
}

fn wheel_textarea(app: &mut TestApp, wrap_selector: &str, dy: f32) {
    let b = app.bounds(&format!("{wrap_selector} >> role:textbox"));
    app.ui.dispatch(InputEvent::Scroll {
        x: b.x + b.width / 2.,
        y: b.y + b.height / 2.,
        delta_x: 0.,
        delta_y: dy,
    });
    app.settle();
    app.frames(3);
}

#[test]
fn inline_single_row_textarea_grows_on_shift_enter_without_hiding_line_one_and_scrolls_past_cap() {
    let mut app = mount();
    let wrap = "#ta-inline-wrap";
    app.click(&format!("{wrap} >> role:textbox"));
    app.frames(2);

    type_text(&mut app, "hello");
    let base = inspect_textarea(&mut app, wrap);
    assert_top_visible(base, "inline line 1");
    assert_caret_visible(base, "inline line 1");
    assert!(
        (base.field.height - 20.0).abs() <= 0.5,
        "rows=1 should start at 1 line (20px), got {:?}",
        base.field
    );

    let shift = Modifiers { shift: true, ..Modifiers::default() };

    // Lines 2..=5: each Shift+Enter grows immediately on frame 0 and never scrolls line 1 away.
    for line in 2..=5 {
        press_key(&mut app, Key::Enter, shift);
        // Even before prepare_frame() runs, explicit newline sizing keeps scroll_y == 0.
        let field_id = app.find(&format!("{wrap} >> role:textbox")).unwrap();
        let immediate_scroll = app.ui.editor_within(field_id).unwrap().scroll_offset().1;
        assert!(
            immediate_scroll <= 0.05,
            "inline Shift+Enter to line {line}: scroll_y spiked immediately to {immediate_scroll}"
        );
        for step in 0..=12 {
            if step > 0 {
                app.frames(1);
            }
            let f = inspect_textarea(&mut app, wrap);
            assert_top_visible(f, &format!("inline Shift+Enter to line {line} frame {step}"));
            assert_caret_visible(f, &format!("inline Shift+Enter to line {line} frame {step}"));
            let expected_h = (line as f32) * 20.0;
            assert!(
                (f.field.height - expected_h).abs() <= 0.5,
                "inline line {line} frame {step}: expected immediate height {expected_h}, got {:?}",
                f.field
            );
        }
        type_text(&mut app, &format!("line {line}"));
        let typed = inspect_textarea(&mut app, wrap);
        assert_top_visible(typed, &format!("inline typed line {line}"));
        assert_caret_visible(typed, &format!("inline typed line {line}"));
    }

    // Lines 6..=8: height stays capped at max_rows=5 (100px) and scrolls so the caret stays visible.
    for line in 6..=8 {
        press_key(&mut app, Key::Enter, shift);
        type_text(&mut app, &format!("line {line}"));
        app.frames(2);
        let f = inspect_textarea(&mut app, wrap);
        assert!(
            (f.field.height - 100.0).abs() <= 0.5,
            "inline line {line}: height must stay capped at max_rows*20 (100px), got {:?}",
            f.field
        );
        assert!(
            f.scroll_y >= ((line - 5) as f32) * 20.0 - 0.5,
            "inline line {line}: content past max_rows must scroll down, got scroll_y={}",
            f.scroll_y
        );
        assert_caret_visible(f, &format!("inline capped line {line}"));
    }

    // Mouse wheel up brings line 1 back into view (scroll_y returns to 0).
    wheel_textarea(&mut app, wrap, -400.0);
    let scrolled_top = inspect_textarea(&mut app, wrap);
    assert_top_visible(scrolled_top, "inline scrolled back to top");
    assert!(
        (scrolled_top.field.height - 100.0).abs() <= 0.5,
        "scrolling up must keep viewport capped at 100px, got {:?}",
        scrolled_top.field
    );

    // Wheel down scrolls back into the overflowed lines.
    wheel_textarea(&mut app, wrap, 400.0);
    let scrolled_bottom = inspect_textarea(&mut app, wrap);
    assert!(
        scrolled_bottom.scroll_y >= 55.0,
        "scrolling down must reach overflowed lines, got scroll_y={}",
        scrolled_bottom.scroll_y
    );

    // Clearing back to a single line contracts cleanly to 20px with scroll_y == 0.
    app.host.set_state("ta_scroll_inline", Value::from("back to one")).unwrap();
    app.frames(2);
    let shrunk = inspect_textarea(&mut app, wrap);
    assert_top_visible(shrunk, "inline shrunk back to 1 line");
    assert!(
        (shrunk.field.height - 20.0).abs() <= 0.5,
        "shrunk inline textarea should return to 20px, got {:?}",
        shrunk.field
    );
    assert_eq!(app.error(), None);
}

#[test]
fn multi_row_textarea_crossing_rows_keeps_line_one_visible_and_caps_cleanly() {
    let mut app = mount();
    let wrap = "#ta-multi-wrap";
    app.click(&format!("{wrap} >> role:textbox"));
    app.frames(2);

    type_text(&mut app, "Line 1");
    press_key(&mut app, Key::Enter, Modifiers::default());
    type_text(&mut app, "Line 2");
    app.frames(2);
    let base = inspect_textarea(&mut app, wrap);
    assert_top_visible(base, "multi base 2 lines");
    assert!((base.field.height - 40.0).abs() <= 0.5, "rows=2 should be 40px, got {:?}", base.field);

    // Crossing from rows=2 to lines 3, 4, 5 with plain Enter must never hide line 1.
    for line in 3..=5 {
        press_key(&mut app, Key::Enter, Modifiers::default());
        for step in 0..=10 {
            if step > 0 {
                app.frames(1);
            }
            let f = inspect_textarea(&mut app, wrap);
            assert_top_visible(f, &format!("multi Enter to line {line} frame {step}"));
            assert_caret_visible(f, &format!("multi Enter to line {line} frame {step}"));
            let expected_h = (line as f32) * 20.0;
            assert!(
                (f.field.height - expected_h).abs() <= 0.5,
                "multi line {line} frame {step}: expected {expected_h}, got {:?}",
                f.field
            );
        }
        type_text(&mut app, &format!("Line {line}"));
    }

    // Backspace deleting line 5 shrinks smoothly back to 4 lines without clipping.
    let field = app.find(&format!("{wrap} >> role:textbox")).unwrap();
    let editor = app.ui.editor_within(field).unwrap();
    let text_len = editor.editor.borrow().text().len();
    editor.set_selection(text_len - 7, text_len); // "\nLine 5"
    press_key(&mut app, Key::Backspace, Modifiers::default());
    let after_bs = inspect_textarea(&mut app, wrap);
    assert_top_visible(after_bs, "multi after backspace to 4 lines");
    assert_caret_visible(after_bs, "multi after backspace to 4 lines");
    assert!(
        (after_bs.field.height - 80.0).abs() <= 0.5,
        "after deleting line 5 expected 80px, got {:?}",
        after_bs.field
    );

    // Exceeding max_rows=5 caps at 100px and scrolls.
    press_key(&mut app, Key::Enter, Modifiers::default());
    type_text(&mut app, "Line 5");
    press_key(&mut app, Key::Enter, Modifiers::default());
    type_text(&mut app, "Line 6");
    app.frames(2);
    let capped = inspect_textarea(&mut app, wrap);
    assert!((capped.field.height - 100.0).abs() <= 0.5, "expected cap 100px, got {:?}", capped.field);
    assert!(capped.scroll_y >= 19.5, "expected scroll_y >= 20 at line 6, got {}", capped.scroll_y);
    assert_caret_visible(capped, "multi capped line 6");

    // Deleting lines 6 and 5 returns below max_rows cleanly (100px -> 80px, scroll_y == 0).
    let field = app.find(&format!("{wrap} >> role:textbox")).unwrap();
    let editor = app.ui.editor_within(field).unwrap();
    let text_len = editor.editor.borrow().text().len();
    editor.set_selection(text_len - 14, text_len); // "\nLine 5\nLine 6"
    press_key(&mut app, Key::Backspace, Modifiers::default());
    let uncap = inspect_textarea(&mut app, wrap);
    assert_top_visible(uncap, "multi shrunk back below cap");
    assert_caret_visible(uncap, "multi shrunk back below cap");
    assert!(
        (uncap.field.height - 80.0).abs() <= 0.5,
        "after deleting lines 5-6 expected 80px, got {:?}",
        uncap.field
    );
    assert_eq!(app.error(), None);
}

#[test]
fn soft_wrap_resize_and_subject_highlight_keep_line_one_visible_without_layout_warnings() {
    let mut app = mount();
    let wrap = "#ta-inline-wrap";
    let base_warnings = zgx::inspect::layout_warnings(&app.ui).len();
    app.click(&format!("{wrap} >> role:textbox"));
    app.frames(2);

    // Type words until soft-wrapping spans 3 lines within max_rows=5.
    for i in 0..10 {
        type_text(&mut app, "meadow ");
        let f0 = inspect_textarea(&mut app, wrap);
        assert_top_visible(f0, &format!("soft-wrap word {i} frame 0"));
        assert_caret_visible(f0, &format!("soft-wrap word {i} frame 0"));
        app.frames(1);
        let f1 = inspect_textarea(&mut app, wrap);
        assert_top_visible(f1, &format!("soft-wrap word {i} frame 1"));
        assert_caret_visible(f1, &format!("soft-wrap word {i} frame 1"));
    }
    let wrapped = inspect_textarea(&mut app, wrap);
    assert!(
        wrapped.field.height >= 40.0 - 0.5 && wrapped.field.height <= 80.0 + 0.5,
        "soft-wrapped text should expand beyond 1 line within cap, got {:?}",
        wrapped.field
    );

    // Shift+Enter after a soft-wrapped line expands immediately with line 1 and caret visible.
    let shift = Modifiers { shift: true, ..Modifiers::default() };
    press_key(&mut app, Key::Enter, shift);
    let after_wrapped_nl = inspect_textarea(&mut app, wrap);
    assert_top_visible(after_wrapped_nl, "Shift+Enter after soft-wrapped line");
    assert_caret_visible(after_wrapped_nl, "Shift+Enter after soft-wrapped line");
    assert!(
        (after_wrapped_nl.field.height - (wrapped.field.height + 20.0)).abs() <= 0.5,
        "Shift+Enter after wrapped line should add one line ({} -> {})",
        wrapped.field.height,
        after_wrapped_nl.field.height
    );
    press_key(&mut app, Key::Backspace, Modifiers::default());
    app.frames(1);

    // Narrowing container within max_rows grows height and keeps line 1 visible.
    app.host.set_state("ta_scroll_width", Value::Num(240.)).unwrap();
    app.frames(2);
    let narrowed_fit = inspect_textarea(&mut app, wrap);
    assert_top_visible(narrowed_fit, "narrowed soft-wrapped textarea within max_rows");
    assert!(
        narrowed_fit.field.height > wrapped.field.height,
        "narrowing width should grow wrapped height ({} -> {})",
        wrapped.field.height,
        narrowed_fit.field.height
    );

    // Narrowing further past max_rows=5 caps height at 100px and keeps the caret scrolled in view.
    app.host.set_state("ta_scroll_width", Value::Num(120.)).unwrap();
    app.frames(2);
    let narrowed_cap = inspect_textarea(&mut app, wrap);
    assert!(
        (narrowed_cap.field.height - 100.0).abs() <= 0.5,
        "narrowing past max_rows must cap height at 100px, got {:?}",
        narrowed_cap.field
    );
    assert!(narrowed_cap.scroll_y > 0.0, "overflowed wrapped text should scroll down");
    assert_caret_visible(narrowed_cap, "narrowed past cap");
    app.host.set_state("ta_scroll_width", Value::Num(320.)).unwrap();
    app.frames(2);

    // Multi-line paste grows immediately on frame 0 without scrolling line 1 off.
    app.host.set_state("ta_scroll_inline", Value::from("")).unwrap();
    app.frames(2);
    app.click(&format!("{wrap} >> role:textbox"));
    app.frames(1);
    type_text(&mut app, "alpha\nbeta\ngamma");
    let pasted = inspect_textarea(&mut app, wrap);
    assert_top_visible(pasted, "multi-line paste frame 0");
    assert_caret_visible(pasted, "multi-line paste frame 0");
    assert!(
        (pasted.field.height - 60.0).abs() <= 0.5,
        "3-line paste should immediately be 60px, got {:?}",
        pasted.field
    );

    // Subject-highlighted TextArea grows cleanly on newlines without hiding line 1.
    let subj_wrap = "#ta-subject-wrap";
    app.click(&format!("{subj_wrap} >> role:textbox"));
    app.frames(2);
    type_text(&mut app, "Fix multiline textarea newline clipping when growing past initial rows");
    press_key(&mut app, Key::Enter, Modifiers::default());
    type_text(&mut app, "Body line describing the exact fix.");
    let subj = inspect_textarea(&mut app, subj_wrap);
    assert_top_visible(subj, "subject highlighted textarea");
    assert_caret_visible(subj, "subject highlighted textarea");
    assert!(subj.field.height >= 40.0 - 0.5, "subject textarea should grow past 1 line, got {:?}", subj.field);

    assert!(
        zgx::inspect::layout_warnings(&app.ui).len() <= base_warnings,
        "TextArea growth introduced layout warnings"
    );
    assert_eq!(app.error(), None);
}

#[test]
fn team_notes_inline_comment_shift_enter_keeps_line_one_visible() {
    let mut app = TestApp::new(|runtime| {
        ScriptHost::new(runtime, ui_dir().join("shell_fixture.luau"))
    });
    app.ui.scene.borrow_mut().resize(1280., 820.);
    app.frames(30);
    assert!(app.host.run_command("settings_stub.sign_in"));
    app.frames(20);
    assert!(app.host.run_command("multiplayer_stub.seed_default"));
    app.frames(20);
    app.click("#shared-row-sh_direct_viewer");
    app.frames(25);
    assert!(
        app.find("#inline-comment-input-wrap >> role:textbox").is_some(),
        "inline comment input did not mount for viewer session"
    );

    let wrap = "#inline-comment-input-wrap";
    app.click(&format!("{wrap} >> role:textbox"));
    app.frames(2);
    type_text(&mut app, "hello");
    let before = inspect_textarea(&mut app, wrap);
    assert_top_visible(before, "team_notes inline line 1");
    assert!((before.field.height - 20.0).abs() <= 0.5, "expected 1-row inline comment (20px), got {:?}", before.field);

    let shift = Modifiers { shift: true, ..Modifiers::default() };
    press_key(&mut app, Key::Enter, shift);
    for step in 0..=12 {
        if step > 0 {
            app.frames(1);
        }
        let f = inspect_textarea(&mut app, wrap);
        assert_top_visible(f, &format!("team_notes inline Shift+Enter frame {step}"));
        assert_caret_visible(f, &format!("team_notes inline Shift+Enter frame {step}"));
        assert!(
            (f.field.height - 40.0).abs() <= 0.5,
            "team_notes inline frame {step}: expected 40px, got {:?}",
            f.field
        );
    }
    type_text(&mut app, "second line");
    let after = inspect_textarea(&mut app, wrap);
    assert_top_visible(after, "team_notes inline line 2 typed");
    assert_caret_visible(after, "team_notes inline line 2 typed");
    assert_eq!(app.error(), None);
}

#[test]
fn comment_layout_and_contextual_comments_luau_suites_pass() {
    let ui = ui_dir();
    for filter in ["comment layout:", "multiplayer-comments:"] {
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
