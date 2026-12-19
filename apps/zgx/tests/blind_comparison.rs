#[test]
fn blind_comparison_dialog() {
    let ui = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui");
    let report = zgx_script::test_runner::run(&ui, Some("blind comparison:"), |outcome| {
        if let Some(failure) = &outcome.failure {
            eprintln!("{}: {failure}", outcome.name);
        }
    })
    .unwrap();
    assert!(!report.outcomes.is_empty());
    assert_eq!(report.failed(), 0);
}
