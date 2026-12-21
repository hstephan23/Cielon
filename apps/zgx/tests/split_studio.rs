#[test]
fn split_studio_suite() {
    let ui = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui");
    for filter in ["split studio:", "multiplayer-catch-up:", "multiplayer-fork-propose:"] {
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
