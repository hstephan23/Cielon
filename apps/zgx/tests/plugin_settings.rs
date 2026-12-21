#[test]
fn plugin_settings_nav_and_fallback() {
    let ui = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui");
    let report = zgx_script::test_runner::run(
        &ui,
        Some("a plugin's settings open under Plugins without adding a duplicate nav entry, and return cleanly"),
        |outcome| {
            if let Some(failure) = &outcome.failure {
                eprintln!("{}: {failure}", outcome.name);
            }
        },
    )
    .unwrap();
    assert!(!report.outcomes.is_empty());
    assert_eq!(report.failed(), 0);
}
