#[test]
fn notification_sounds_suite() {
    let ui = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui");
    for filter in ["chimes:", "notifications sound style"] {
        let report = zgx_script::test_runner::run(&ui, Some(filter), |outcome| {
            if let Some(failure) = &outcome.failure {
                eprintln!("{}: {failure}", outcome.name);
            }
        })
        .unwrap();
        assert!(!report.outcomes.is_empty(), "no tests matched {filter}");
        assert_eq!(report.failed(), 0, "{filter}: {report:?}");
    }
}
