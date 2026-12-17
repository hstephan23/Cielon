use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use zgx::scene::Rect;
use zgx_desktop::FontData;
use zgx_gpu::GpuRenderer;
use zgx_script::{ScriptHost, Value, testing::TestApp};

fn ui_dir() -> PathBuf {
    std::env::var_os("ZERON_ZGX_TEST_UI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui"))
}

#[derive(Default)]
struct Log {
    events: Vec<(String, usize)>,
    prepare_rect: Option<(f64, f64, f64, f64)>,
}

fn mount_intro(w: f32, h: f32, log: Rc<RefCell<Log>>, frame: Rc<RefCell<usize>>) -> TestApp {
    let app = TestApp::new(move |runtime| {
        let host = ScriptHost::new(runtime, ui_dir().join("intro.luau"));
        host.shared("onboarding.width", 680.0);
        host.shared("onboarding.height", 500.0);
        host.shared("onboarding.radius", 16.0);
        host.shared("onboarding.arrived", false);
        host.shared("onboarding.prepare_hidden", true);
        host.action("appearance", |_| {});
        host.action("close", |_| {});

        for name in ["interactive", "reveal", "done"] {
            let log = log.clone();
            let frame = frame.clone();
            host.action(name, move |_| {
                log.borrow_mut().events.push((name.to_string(), *frame.borrow()));
            });
        }
        {
            let log = log.clone();
            let frame = frame.clone();
            host.action("prepare", move |rect| {
                let f = |k: &str| rect.field(k).and_then(Value::as_f64).unwrap_or(-1.0);
                let mut l = log.borrow_mut();
                l.prepare_rect = Some((f("x"), f("y"), f("w"), f("h")));
                l.events.push(("prepare".to_string(), *frame.borrow()));
            });
        }
        host
    });
    app.ui.scene.borrow_mut().resize(w, h);
    app
}

fn step_frames(app: &TestApp, frame: &Rc<RefCell<usize>>, n: usize) {
    for _ in 0..n {
        *frame.borrow_mut() += 1;
        app.frames(1);
    }
}

#[test]
fn auto_handoff_uses_real_display_bounds_and_finishes_cleanly() {
    let log = Rc::new(RefCell::new(Log::default()));
    let frame = Rc::new(RefCell::new(0usize));
    let app = mount_intro(1512., 982., log.clone(), frame.clone());

    // ~2.6s at 60fps (160 frames) should cleanly complete splash + decode + reveal + done.
    step_frames(&app, &frame, 170);
    assert_eq!(app.error(), None, "intro.luau failed: {:?}", app.error());

    let log = log.borrow();
    assert_eq!(
        log.prepare_rect,
        Some((416.0, 202.0, 680.0, 500.0)),
        "prepare() should use real display size (1512x982), not fallback 1440x900"
    );

    let names: Vec<&str> = log.events.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        names,
        vec!["prepare", "interactive", "reveal", "done"],
        "unexpected lifecycle sequence: {:?}",
        log.events
    );
    let interactive_f = log.events[1].1;
    let reveal_f = log.events[2].1;
    let done_f = log.events[3].1;
    assert!(interactive_f < 15, "interactive should fire right away, got frame {interactive_f}");
    assert!(reveal_f > interactive_f + 70, "reveal should wait until splash + decode complete, got {reveal_f}");
    assert!(done_f > reveal_f && done_f < 165, "done should finish briskly after reveal, got {done_f}");
}

#[test]
fn escape_skips_early_and_still_completes_handoff() {
    let log = Rc::new(RefCell::new(Log::default()));
    let frame = Rc::new(RefCell::new(0usize));
    let mut app = mount_intro(1280., 800., log.clone(), frame.clone());

    step_frames(&app, &frame, 18);
    app.keys("Escape");
    step_frames(&app, &frame, 75);
    assert_eq!(app.error(), None, "intro.luau failed on skip: {:?}", app.error());

    let log = log.borrow();
    let names: Vec<&str> = log.events.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        names,
        vec!["prepare", "interactive", "reveal", "done"],
        "skip should preserve full handoff order: {:?}",
        log.events
    );
    let done_f = log.events[3].1;
    assert!(done_f < 80, "Escape skip should finish quickly (< 1.3s), got frame {done_f}");
}

#[test]
fn click_skips_early_and_still_completes_handoff() {
    let log = Rc::new(RefCell::new(Log::default()));
    let frame = Rc::new(RefCell::new(0usize));
    let mut app = mount_intro(1280., 800., log.clone(), frame.clone());

    step_frames(&app, &frame, 18);
    app.click("#intro");
    step_frames(&app, &frame, 75);
    assert_eq!(app.error(), None, "intro.luau failed on click skip: {:?}", app.error());

    let log = log.borrow();
    let names: Vec<&str> = log.events.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        names,
        vec!["prepare", "interactive", "reveal", "done"],
        "click skip should preserve full handoff order: {:?}",
        log.events
    );
    let done_f = log.events[3].1;
    assert!(done_f < 80, "click skip should finish quickly (< 1.3s), got frame {done_f}");
}

#[test]
#[ignore = "run on purpose: writes intro animation keyframes for visual inspection"]
fn capture_intro_keyframes() {
    let out = PathBuf::from(std::env::var("INTRO_SHOTS_OUT").expect("INTRO_SHOTS_OUT"));
    std::fs::create_dir_all(&out).unwrap();
    let (w, h, scale) = (1280.0_f32, 800.0_f32, 2.0_f32);

    for (theme_name, back) in [("dark", [0x1a_u8, 0x1b, 0x22]), ("light", [0xec_u8, 0xee, 0xf3])] {
        let log = Rc::new(RefCell::new(Log::default()));
        let frame = Rc::new(RefCell::new(0usize));
        let app = mount_intro(w, h, log.clone(), frame.clone());

        let mut gpu = GpuRenderer::new((w * scale) as u32, (h * scale) as u32).unwrap();
        gpu.set_scale_factor(scale);
        for bytes in [
            &include_bytes!("../fonts/Geist.ttf")[..],
            include_bytes!("../fonts/Geist-Medium.ttf"),
            include_bytes!("../fonts/Geist-SemiBold.ttf"),
            include_bytes!("../fonts/GeistMono.ttf"),
        ] {
            FontData::new(Arc::<[u8]>::from(bytes))
                .unwrap()
                .install(&mut gpu.text_system().borrow_mut());
        }
        gpu.install_text(&mut app.ui.scene.borrow_mut());
        app.ui.refresh_text_geometry();

        // Capture exact frame milestones (~16ms per frame)
        let milestones: &[(usize, &str)] = &[
            (22, "f022-arrive"),
            (34, "f034-glimm-center"),
            (46, "f046-ripple"),
            (72, "f072-decode-early"),
            (80, "f080-decode-mid"),
            (108, "f108-solid"),
        ];
        let mut cur = 0usize;
        for &(target_f, label) in milestones {
            step_frames(&app, &frame, target_f - cur);
            cur = target_f;
            assert_eq!(app.error(), None, "error at {label}: {:?}", app.error());

            app.ui.prepare_frame();
            let _ = app.ui.scene.borrow_mut().flush();
            let all = [Rect { x: 0., y: 0., width: w, height: h }];
            gpu.render(&app.ui.scene.borrow(), &all).unwrap();
            let mut rgba = gpu.readback().unwrap();
            for px in rgba.chunks_exact_mut(4) {
                let a = px[3] as u32;
                for c in 0..3 {
                    px[c] = (px[c] as u32 + back[c] as u32 * (255 - a) / 255).min(255) as u8;
                }
                px[3] = 255;
            }
            let path = out.join(format!("{theme_name}-{label}.png"));
            let file = std::fs::File::create(&path).unwrap();
            let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), (w * scale) as u32, (h * scale) as u32);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&rgba).unwrap();
            println!("captured {}", path.display());
        }
    }
}
