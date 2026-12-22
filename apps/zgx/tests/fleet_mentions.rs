#[test]
fn fleet_mentions_luau_suite_passes() {
    let ui = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui");
    let report = zgx_script::test_runner::run(&ui, Some("fleet-mentions:"), |outcome| {
        if let Some(failure) = &outcome.failure {
            eprintln!("{}: {failure}", outcome.name);
        }
    })
    .expect("luau tests run");
    assert!(!report.outcomes.is_empty(), "no test matched fleet-mentions:");
    assert_eq!(report.failed(), 0, "fleet-mentions: {report:?}");
}
